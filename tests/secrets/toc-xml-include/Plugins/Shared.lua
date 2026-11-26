---@diagnostic disable: unused-local, empty-block
-- Loaded through both TOCs' XML (`Plugins/modules.xml`): every flavor, retail
-- included, so secret values apply — until a guard excludes retail.

local hp = UnitHealth("target")
--    ^ hover: (local) hp: secret<number>
if UnitHealth("target") > 0 then end
-- ^ diag: secret-comparison
if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE then
    if hp > 0 then end
end
