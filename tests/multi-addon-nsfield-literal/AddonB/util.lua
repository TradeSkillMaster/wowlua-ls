---@diagnostic disable: unused-local
-- Fills this addon's `ns.Util` (data.lua); AddonA's is an `A_Util`.
---@class B_NS
local _, ns = ...

---@param a number
---@return string
function ns.Util.Format(a) return "#" .. a end
ns.Util.count = 3
local Util = ns.Util
---@param x number
---@return number
function Util.Clamp(x) return x end
function ns.Util:Count() return self.count end
--                                     ^ hover: (field) count: number
-- Names AddonA's `A_Util` defines too.
---@return string
function ns.Util.Size() return "x" end
ns.Util.total = "s"

ns.shape.b = 2
