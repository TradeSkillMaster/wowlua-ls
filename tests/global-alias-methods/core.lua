---@diagnostic disable: create-global
-- The table global every other file reaches through a local.
AliasAddon = {}

-- A file that creates its global and then shadows it with a local of the same name.
AliasOwn = {}
local AliasOwn = AliasOwn

---@param s string
---@return string
function AliasOwn.Trim(s) return s end

-- A local assigned again may be another table: what is defined through it isn't the
-- global's.
local Moved = AliasOwn
Moved = {}
---@param n number
function Moved.Lost(n) return n end
