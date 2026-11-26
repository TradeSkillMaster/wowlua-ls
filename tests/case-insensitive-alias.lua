---@diagnostic disable: unused-local
-- `@alias (case-insensitive)`: string literals the game compares without regard
-- to case. An argument spelling a member in any casing is that member.

---@alias (case-insensitive) CiPoint "TOPLEFT"|"CENTER"|"BOTTOMRIGHT"
---@alias ExactPoint "TOPLEFT"|"CENTER"|"BOTTOMRIGHT"

---@param point CiPoint
---@param relativePoint? CiPoint
local function anchor(point, relativePoint) end

---@param point ExactPoint
local function exact(point) end

-- ── Any casing of a member is accepted ──────────────────────────────────

anchor("topleft")
anchor("Center", "bottomRight")
anchor("TOPLEFT", nil)

-- ── A string that is no member in any casing is still rejected ──────────

anchor("middle")
--     ^ diag: type-mismatch
anchor("TOPLEFT", "top")
--                ^ diag: type-mismatch

-- ── An alias without the modifier stays exact ───────────────────────────

exact("topleft")
--    ^ diag: type-mismatch

-- ── A union of literals: each one must be a member in some casing ───────

---@param members "topleft"|"Center"
---@param stray "topleft"|"top"
local function either(members, stray)
    anchor(members)
    anchor(stray)
    --     ^ diag: type-mismatch
end

-- ── Members other than string literals stay as they are ─────────────────

---@alias (case-insensitive) CiToggle "ON"|"OFF"|nil

---@param mode CiToggle
local function toggle(mode) end

toggle("on")
toggle(nil)
toggle(1)
--     ^ diag: type-mismatch

-- ── A value of the type shows and flows as its canonical members ────────

---@return CiPoint
local function getPoint() return "CENTER" end

local point = getPoint()
--    ^ hover: (local) point: "TOPLEFT" | "CENTER" | "BOTTOMRIGHT"
anchor(point)
exact(point)

-- Another case-insensitive type spelling its members differently takes it.
---@alias (case-insensitive) CiMixedPoint "TopLeft"|"Center"|"BottomRight"

---@param mixedPoint CiMixedPoint
local function mixed(mixedPoint) end

mixed(point)
mixed("CENTER")

-- `==` is exact in Lua, so a match narrows to the literal compared against.
if point == "CENTER" then
    anchor(point)
    --     ^ hover: (local) point: "CENTER"
end

-- A table keyed by the canonical names reads through the type.
local offsets = { TOPLEFT = 1, CENTER = 2, BOTTOMRIGHT = 3 }
local offset = offsets[point]
--    ^ hover: (local) offset: number

-- ── Overloads tell apart by the literal, in any casing ──────────────────

---@alias (case-insensitive) CiCount "COUNT"
---@alias (case-insensitive) CiName "NAME"

---@overload fun(kind: CiCount): number
---@overload fun(kind: CiName): string
---@param kind CiCount|CiName
---@return number|string
local function describe(kind) return 0 end

local count = describe("count")
--    ^ hover: (local) count: number
local name = describe("Name")
--    ^ hover: (local) name: string

-- `~=` with the canonical spelling doesn't rule a value out: it may be another
-- casing of it.
---@param kind CiCount
local function onlyCount(kind)
    if kind ~= "COUNT" then
        describe(kind)
        --       ^ hover: (param) kind: "COUNT"
    end
end

-- ── Completion offers the canonical spellings ───────────────────────────

anchor("")
--      ^ comp: TOPLEFT, CENTER, BOTTOMRIGHT  diag: type-mismatch
