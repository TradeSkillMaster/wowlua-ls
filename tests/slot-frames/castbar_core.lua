---@diagnostic disable: unused-local
-- An addon object a call creates by name and holds in a local: the members other
-- files give the named global (through a local bound to `_G.Name`, or
-- `_G["Name"]`) read through the local as through the global, in every file.
local _, ns = ...
local Castbars = CreateFrame("Frame", "LedgerCastbars")
Castbars:RegisterEvent("PLAYER_LOGIN")
Castbars.config = ns.config

function Castbars:GetUnitKind(unit)
    return unit
end

function Castbars:OnCastStart(unit)
    self:DisplayCastbar(unit)
--       ^ hover: (field) DisplayCastbar: fun(self: Frame & { GetUnitKind: fun(self: Frame, unit: any): any, OnCastStart: fun(self: Frame, unit: any): number }, unit: string): string
    Castbars:HideCastbar(unit)
    local width = self.barWidth
--        ^ hover: (local) width: number
    local last = self.lastUnit
--        ^ hover: (local) last: string
    return width
end
