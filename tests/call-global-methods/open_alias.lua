-- Functions defined on the library through a local holding its global.
local Lib = _G["OpenCallLib"]
Lib.Math = {}
---@param a number
function Lib.Math.Percent(a) return a end

---@param a number
---@param b number
function Lib:Percent(a, b)
    self:Core()
    self:Percent("x", b)
--               ^ diag: type-mismatch
    return a + b
end
