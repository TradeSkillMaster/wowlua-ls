---@diagnostic disable: unused-local
-- A frame of a declared class a call creates by name, whose methods another file
-- defines through `_G["Name"]`: a member the class declares reads as declared.
---@class LedgerOptionsFrame: Frame
---@field LoadAndShow fun(self: LedgerOptionsFrame, sub: Frame)
local frame = CreateFrame("Frame", "LedgerOptionsPanel", UIParent)
function frame:Refresh() end
