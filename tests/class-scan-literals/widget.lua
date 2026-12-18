-- A class's fields its methods write a literal, a parameter, a record or an
-- empty list: other files read the types its file gives them.
---@class LitWidget
local Widget = {}

---@param label string
function Widget:Init(label)
    self.label = label
    self.width = 100
    self.shown = false
    self.pos = { x = 1, y = 2 }
    self.names = {}
end

---@param name string
function Widget:AddName(name)
    table.insert(self.names, name)
end
