---@diagnostic disable: unused-local
local _, ns = ...

---@class LitEnrage
local proto = {}
local mt = { __index = proto }

function ns.NewEnrage()
    local bar = ns.NewTimer("berserk")
    ---@class LitEnrage
    local obj = setmetatable({ bar = bar }, mt)
    return obj
end

function proto:Check()
    local option = self.bar.option
    --    ^ hover: (local) option: string
    local spellId = self.bar.spellId
    --    ^ hover: (local) spellId: string | number | nil
    local count = self.bar.count
    --    ^ hover: (local) count: number
    local enabled = self.bar.enabled
    --    ^ hover: (local) enabled: boolean
    local described = self.bar:Describe()
    --    ^ hover: (local) described: string
end
