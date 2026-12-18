---@class LitItemTable: LitTable
local LitItemTable = DefineLitTable("LitItemTable", "LitTable")

function LitItemTable:__init()
    self._customCol = "item"
end
