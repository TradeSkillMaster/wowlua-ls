---@diagnostic disable: unused-local, empty-block
-- No `.wowluarc.json`; the `.toc` declares Forever, which runs the retail
-- client, secret values included.

local hp = UnitHealth("target")
--    ^ hover: (local) hp: secret<number>
if hp > 0 then end
-- ^ diag: secret-comparison

-- Forever reports `WOW_PROJECT_CAMELOT`, so a mainline guard is false here and
-- the secret guard behind it decides nothing.
local function MainlineOnlyGuard()
    local mine = UnitHealth("target")
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE and issecretvalue(mine) then return end
    if mine > 1 then end
    -- ^ diag: secret-comparison
    local theirs = UnitHealth("target")
    if WOW_PROJECT_ID == WOW_PROJECT_CAMELOT and issecretvalue(theirs) then return end
    if theirs > 1 then end
end
