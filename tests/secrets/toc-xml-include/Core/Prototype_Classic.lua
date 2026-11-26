---@diagnostic disable: unused-local, empty-block
-- Loaded only through `modules_Classic.xml`, which only the Classic TOCs list:
-- the file never runs on the retail client, so secret values don't apply.

local hp = UnitHealth("target")
--    ^ hover: (local) hp: number
if hp / UnitHealthMax("target") < 0.5 then end
local seen = {}
seen[UnitName("target")] = true
if UnitIsAFK("target") then end
