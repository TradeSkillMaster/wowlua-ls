local _, ns = ...
local N = ns

---@param s string
---@return string
function N.Format(s) return s end

---@param s string
---@return number
N.Count = function(s) return #s end

---@class AliasWidget
local Widget = {}
local W = Widget

---@param width number
function W:SetWidth(width) self.width = width end

---@type AliasWidget
ns.widget = Widget
