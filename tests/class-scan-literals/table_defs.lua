---@diagnostic disable: create-global
-- A `@defclass` factory's classes: the literals their constructors and static
-- fields write are registered, the class harvest types them.
---@class LitTableBase
---@constructor __init

---@generic T: LitTableBase
---@defclass T
---@param name `T`
---@param parent? string
---@return T
function DefineLitTable(name, parent)
    return {}
end

local LitTable = DefineLitTable("LitTable")
LitTable.MAX_ROWS = 20
LitTable.DEFAULT_ROW = CreateLitRow()

function LitTable:__init()
    self._rows = 0
    self._title = "Table"
    self._customCol = false
    self._header = CreateLitRow()
end

function LitTable:HasCustomCol()
    -- A subclass may set its own column: the base reads its `false` as `boolean`.
    local custom = self._customCol and self._title
    --    ^ hover: (local) custom: false | string
    if custom then
        return true
    end
    return false
end
