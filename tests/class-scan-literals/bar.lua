-- A class's instances its file builds and enlarges: a subclass another file
-- declares lists the field as reads of it give it.
local _, ns = ...

---@class LitBar
local barProto = {}
local mt = { __index = barProto }

---@return LitBar
function ns.NewBar()
    ---@class LitBar
    local bar = setmetatable({ enlarged = nil, small = true }, mt)
    return bar
end

function barProto:Enlarge()
    self.enlarged = true
end

function barProto:Shrink()
    self.enlarged = nil
end
