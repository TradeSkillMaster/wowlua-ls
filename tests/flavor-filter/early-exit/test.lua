---@diagnostic disable: unused-local, unused-function
-- Project targets retail + classic_era. An early exit (or `assert`) narrows the
-- code after it in its block; the code above it, and the exit's own body, run on
-- every flavor the block does.

local function ExitInFunction()
    AbandonQuest()
    -- ^ diag: wrong-flavor-api
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then
        -- The exit runs on retail, where the API is missing.
        AbandonQuest()
        -- ^ diag: wrong-flavor-api
        return
    end
    AbandonQuest()
end

local function AssertInFunction()
    PlayerGetTimerunningSeasonID()
    -- ^ diag: wrong-flavor-api
    assert(WOW_PROJECT_ID == WOW_PROJECT_MAINLINE)
    PlayerGetTimerunningSeasonID()
end

local function SuccessiveExits()
    if WOW_PROJECT_ID == WOW_PROJECT_CLASSIC then return end
    PlayerGetTimerunningSeasonID()
    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then return end
    -- Nothing is left past both exits.
    AbandonQuest()
end

-- File level: everything above the exit runs on every targeted flavor.
PlayerGetTimerunningSeasonID()
-- ^ diag: wrong-flavor-api
local function DefinedAbove()
    PlayerGetTimerunningSeasonID()
    -- ^ diag: wrong-flavor-api
end
if WOW_PROJECT_ID ~= WOW_PROJECT_MAINLINE then return end
PlayerGetTimerunningSeasonID()
local function DefinedBelow()
    PlayerGetTimerunningSeasonID()
    AbandonQuest()
    -- ^ diag: wrong-flavor-api
end
