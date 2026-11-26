---@diagnostic disable: unused-local, unused-function, empty-block
-- No `.wowluarc.json` and no `.toc`: secret values apply (no flavor signal
-- counts as retail), but flavor guards still scope the diagnostics.

local hp = UnitHealth("target")
local maxHp = UnitHealthMax("target")
if UnitHealth("target") > 0 then end
-- ^ diag: secret-comparison

-- `WOW_PROJECT_ID` comparisons, both senses, and their else-branches.
if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then
    if UnitHealth("target") > 0 then end
    -- ^ diag: secret-comparison
else
    local pct = hp / maxHp
    local seen = {}
    seen[UnitName("target")] = true
    if UnitIsAFK("target") then end
    C_ChatInfo.SendAddonMessage("PFX", UnitName("target"), "PARTY")
    if hp > 0 then end
    local short = UnitName("target"):sub(1, 3)
    for i = 1, hp do end
end
if WOW_PROJECT_ID == WOW_PROJECT_CLASSIC then
    if hp > 0 then end
    local inside = hp
    --    ^ hover: (local) inside: number
end
if WOW_PROJECT_ID == WOW_PROJECT_MISTS_CLASSIC then
    local neg = -hp
end
if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE then
    if hp > 0 then end
else
    if UnitHealth("target") > 0 then end
    -- ^ diag: secret-comparison
end
if not (WOW_PROJECT_ID == WOW_PROJECT_MAINLINE) then
    if hp > 0 then end
end

-- Early exits.
local function ClassicOnly()
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then return end
    return hp > 0
end
local function RetailOnly()
    if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE then return end
    return UnitHealth("target") > 0
    --     ^ diag: secret-comparison
end

-- `@flavor-narrows` function and boolean guards.
---@flavor-narrows retail
---@return boolean
local function IsRetail() return WOW_PROJECT_ID == WOW_PROJECT_MAINLINE end
if not IsRetail() then
    if hp > 0 then end
end
if IsRetail() then
    if UnitHealth("target") > 0 then end
    -- ^ diag: secret-comparison
end

---@type boolean
---@flavor-narrows classic_era
local isEra = WOW_PROJECT_ID == WOW_PROJECT_CLASSIC
if isEra then
    if hp > 0 then end
end

-- Guards in the same condition: the right side of an `and` is scoped by the
-- flavor guard on its left, for every secret-* check.
if WOW_PROJECT_ID == WOW_PROJECT_CLASSIC and hp > 2 then end
if not IsRetail() and hp > 3 then end
if isEra and hp > 4 then end
if isEra and hp / maxHp > 0.5 then end
if isEra and UnitIsAFK("target") then end
local roleColors = {}
if isEra and roleColors[UnitGroupRolesAssigned("target")] then end
if isEra and C_ChatInfo.SendAddonMessage("PFX", UnitName("target"), "PARTY") then end
if isEra and UnitName("target"):upper() == "BOSS" then end
if isEra and #UnitName("target") > 0 then end
local lateral = isEra and hp > 5
local eraHealth = isEra and hp
--                          ^ hover: (local) hp: number
if IsRetail() and UnitHealth("target") > 6 then end
--                ^ diag: secret-comparison
if IsRetail() and UnitName("target"):upper() == "BOSS" then end
--                ^ diag: secret-access

-- Unannotated flags: a `WOW_PROJECT_ID` comparison initializer is a guard.
local isEraInferred = WOW_PROJECT_ID == WOW_PROJECT_CLASSIC
if isEraInferred then
    if hp > 7 then end
end
if isEraInferred and hp > 8 then end
local isRetailInferred = WOW_PROJECT_ID == WOW_PROJECT_MAINLINE
if not isRetailInferred then
    if hp > 9 then end
end
if isRetailInferred then
    if UnitHealth("target") > 10 then end
    -- ^ diag: secret-comparison
end

-- A flag holding a `@flavor-narrows` function's result is that guard.
local isRetailCalled = IsRetail()
if not isRetailCalled then
    if hp > 11 then end
end
if isRetailCalled then
    if UnitHealth("target") > 12 then end
    -- ^ diag: secret-comparison
end

-- An early exit narrows only the code after it: the code above runs on retail.
local function CheckThenExit()
    if UnitHealth("target") > 13 then end
    -- ^ diag: secret-comparison
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then return end
    if hp > 14 then end
end

-- A secret guard behind a flavor guard that holds wherever secrets exist (the
-- retail client) decides alone there: past `if retail and secret then return`,
-- the value is readable on every flavor.
local function GuardedByFlavor()
    local mine = UnitHealth("target")
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE and issecretvalue(mine) then return end
    if mine > 15 then end
    local theirs = UnitHealth("target")
    if isRetailInferred and not canaccessvalue(theirs) then return end
    if theirs > 16 then end
    local ours = UnitHealth("target")
    if isEra or issecretvalue(ours) then return end
    if ours > 17 then end
    -- A guard that holds only off the retail client decides nothing there.
    local yours = UnitHealth("target")
    if isEra and issecretvalue(yours) then return end
    if yours > 18 then end
    -- ^ diag: secret-comparison
end
