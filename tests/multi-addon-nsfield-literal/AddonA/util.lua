---@diagnostic disable: unused-local
-- AddonA types `ns.Util` with a class; AddonB writes its own `ns.Util` and fills it
-- from another file (AddonB/util.lua). Neither addon's members reach the other's.
local _, ns = ...

---@class A_Util
---@field secret string
local Util = {}
function Util.Bar() return 1 end
-- AddonB writes members of these names on its own `ns.Util`.
---@return number
function Util.Size() return 1 end
Util.total = 1
ns.Util = Util
