-- Frames a call creates by name, given functions through the local holding them.
local F = CreateFrame("Frame", "CallLocalFrame", UIParent, "BackdropTemplate")
F.limit = 5

---@param count number
---@return string
function F:Refresh(count)
--         ^ hover: (method) function CallLocalFrame:Refresh(count: number)\n  -> string
    self:Hide()
    self.shown = count
    return "x"
end

---@param text string
F.Say = function(text) print(text) end

---@secret-guard v is-secret
function F.IsSecret(v) return issecretvalue(v) end

-- One a function builds.
local function build()
    local panel = CreateFrame("Frame", "CallLocalPanel")
    ---@param count number
    function panel:Fill(count) self:Refill(count) end
    ---@param count number
    function panel:Refill(count) print(count) end
    panel:Refil()
--        ^ diag: undefined-field
    return panel
end
build()

-- The same local name in two blocks is two frames.
do
    local block = CreateFrame("Frame", "CallBlockOne")
    ---@param n number
    function block:Set(n) print(n) end
end
do
    local block = CreateFrame("Frame", "CallBlockTwo")
    ---@param s string
    function block:Set(s) print(s) end
end

-- A local assigned again may hold another object: what is defined through it isn't
-- known to be the frame's, nor is what a parameter of its name is given.
local moved = CreateFrame("Frame", "CallMovedFrame")
moved = CreateFrame("Frame")
---@param n number
function moved:Set(n) print(n) end

local shadowed = CreateFrame("Frame", "CallShadowedFrame")
local function decorate(shadowed)
--                      ^ diag: shadowed-local
    ---@param n number
    function shadowed:Set(n) print(n) end
end
decorate(shadowed)
