---@diagnostic disable: empty-block
-- Project targets Retail + Forever via `.wowluarc.json`.

C_MawBuffs.HasAnyMawBuffs()
-- ^ diag: wrong-flavor-api
C_SwingTimer.IsTargetWithinSwingRange(Enum.PlayerSwingType.MainHand)
-- ^ diag: wrong-flavor-api
PlayerGetTimerunningSeasonID()
-- ^ doc: Flavors: Retail, Forever

-- Forever reports WOW_PROJECT_CAMELOT, so `~= WOW_PROJECT_MAINLINE` still runs there.
if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE then
    C_MawBuffs.HasAnyMawBuffs()
    -- ^ diag: wrong-flavor-api
end

-- Ruling out both targets leaves nothing to check.
if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE and WOW_PROJECT_ID ~= WOW_PROJECT_CAMELOT then
    C_MawBuffs.HasAnyMawBuffs()
end

-- An early exit on the retail client's constants does the same.
local function ClassicOnly()
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE or WOW_PROJECT_ID == WOW_PROJECT_CAMELOT then return end
    C_MawBuffs.HasAnyMawBuffs()
    C_SwingTimer.IsTargetWithinSwingRange(Enum.PlayerSwingType.MainHand)
end

---@flavor-narrows retail
---@return boolean
local function IsRetail() return WOW_PROJECT_ID == WOW_PROJECT_MAINLINE end

if IsRetail() then
    C_MawBuffs.HasAnyMawBuffs()
else
    C_SwingTimer.IsTargetWithinSwingRange(Enum.PlayerSwingType.MainHand)
end
