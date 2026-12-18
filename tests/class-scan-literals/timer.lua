-- A class whose file builds its instances under a `---@class` constructor and
-- whose methods read those entries: the scan registers the fields, the class
-- harvest types them, a method's write that reads another entry included.
local _, ns = ...

---@class LitTimer
local proto = {}
local mt = { __index = proto }

---@param name string
---@param spellId string|number?
---@return LitTimer
function ns.NewTimer(name, spellId)
    ---@class LitTimer
    local obj = setmetatable({
        id = name,
        spellId = spellId,
        count = 0,
        enabled = true,
    }, mt)
    return obj
end

function proto:AddOption(optionName)
    self.option = optionName or self.id
end

function proto:Describe()
    return self.id
end
