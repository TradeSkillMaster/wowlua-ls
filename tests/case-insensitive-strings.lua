---@diagnostic disable: unused-local
-- String arguments the game compares without regard to case (the stub aliases
-- stub_gen marks `(case-insensitive)`): any casing of a member is accepted.

local frame = CreateFrame("Frame")

-- ── Anchor points ────────────────────────────────────────────────────────

frame:SetPoint("topleft")
frame:SetPoint("TopLeft", UIParent, "bottomRight", 0, 0)
frame:SetPoint("BOTTOMLeft")
frame:StartSizing("bottomright")
frame:SetPoint("middle")
--             ^ diag: type-mismatch

-- ── Draw layers ──────────────────────────────────────────────────────────

local texture = frame:CreateTexture(nil, "overlay")
local text = frame:CreateFontString(nil, "Artwork", "GameFontNormal")
texture:SetDrawLayer("background", 1)
frame:CreateTexture(nil, "foreground")
--                       ^ diag: type-mismatch

-- ── Strata, justification, orientation, looping, clicks ─────────────────

frame:SetFrameStrata("tooltip")
text:SetJustifyH("left")
text:SetJustifyV("middle")
local bar = CreateFrame("StatusBar")
bar:SetOrientation("vertical")
local group = frame:CreateAnimationGroup()
group:SetLooping("repeat")
local button = CreateFrame("Button")
button:RegisterForClicks("anyUp", "rightButtonDown")

-- ── Inventory slot names and frame types ────────────────────────────────

local slotID = GetInventorySlotInfo("MainHandSlot")
local pool = CreateFramePool("button")

-- ── Left exact: no evidence the game takes another casing ───────────────

texture:SetBlendMode("add")
--                   ^ diag: type-mismatch
GameTooltip:SetOwner(frame, "anchor_cursor")
--                          ^ diag: type-mismatch
-- FrameXML indexes `RAID_CLASS_COLORS` with the name, so case matters.
local r, g, b = GetClassColor("warrior")
--                            ^ diag: type-mismatch

-- ── Values of the type are strings ──────────────────────────────────────

local point = frame:GetPoint()
--         ^ hint: : FramePoint
local lower = point:lower()
--    ^ hover: (local) lower: string
--                  ^ def: external
local points = { (frame:GetPoint()) }
--    ^ hover: (local) points: string[]

-- A `type()` guard sees a string.
---@param anchor FramePoint|number
local function place(anchor)
    if type(anchor) == "string" then
        frame:SetPoint(anchor)
    else
        frame:SetWidth(anchor)
        --             ^ hover: (param) anchor: number
    end
end

-- An optional one shows as the union of its literals and `nil`.
---@param justify JustifyVertical?
local function justifyCopy(justify)
    local copy = justify
    --    ^ hover: (local) copy: "TOP" | "BOTTOM" | "MIDDLE" | nil
    return copy
end

-- ── Completion offers the canonical spellings ───────────────────────────

frame:SetFrameStrata("")
--                    ^ comp: PARENT, BACKGROUND, LOW, MEDIUM, HIGH, DIALOG, FULLSCREEN, FULLSCREEN_DIALOG, TOOLTIP, BLIZZARD  diag: type-mismatch
