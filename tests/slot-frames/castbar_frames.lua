---@diagnostic disable: unused-local
-- Members given through a local bound to the named global.
local Castbars = _G.LedgerCastbars

Castbars.barWidth = 10

---@param unit string
function Castbars:DisplayCastbar(unit)
    self.lastUnit = unit
--       ^ hover: (field) lastUnit: string
    local kind = self:GetUnitKind(unit)
    return unit
end
