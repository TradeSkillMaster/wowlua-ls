---@diagnostic disable: unused-local
-- The fields a `setmetatable` constructor writes on its instance take the types
-- the instance's class declares: no `unknown-field-type` on a declared field
-- written an untyped value, in either form of the constructor. A field the class
-- doesn't declare is still an injected one, whose untyped value is unknown —
-- the workspace scan's own `any` for that write declares nothing.

---@class MetaWidget
---@field name string
---@field count number
local MetaWidget = {}
MetaWidget.__index = MetaWidget

---@return MetaWidget
function MetaWidget.new(name, count)
    local self = setmetatable({}, MetaWidget)
    self.name = name
    self.count = count
    self.extra = name
    -- ^ diag: inject-field  diag: unknown-field-type
    return self
end

---@return MetaWidget
function MetaWidget.build(name, count)
    local self = {}
    setmetatable(self, MetaWidget)
    self.name = name
    self.count = count
    return self
end

local widget = MetaWidget.new("a", 1)
local widgetName = widget.name
--    ^ hover: (local) widgetName: string
