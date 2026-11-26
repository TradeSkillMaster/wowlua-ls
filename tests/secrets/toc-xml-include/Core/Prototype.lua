---@diagnostic disable: unused-local, empty-block
-- Loaded only through the retail TOC's `modules.xml`: retail alone.

local hp = UnitHealth("target")
--    ^ hover: (local) hp: secret<number>
if hp > 0 then end
-- ^ diag: secret-comparison
