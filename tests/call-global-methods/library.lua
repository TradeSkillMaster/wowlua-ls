---@diagnostic disable: create-global
---@class CallWidget
local Widget = {}
function Widget:Draw() end

---@return CallWidget
function NewCallWidget() return Widget end

CallWidgetGlobal = NewCallWidget()
function CallWidgetGlobal:Move()
    self:Draw()
    self:Drwa()
--       ^ diag: undefined-field
end

function NewCallShape() return { Draw = function() end } end
CallShapeGlobal = NewCallShape()
function CallShapeGlobal:Move() end

-- A bare `table` says nothing of its members: what files write is all there is, so a
-- misspelled one is still reported.
---@return table
function NewCallTable() return {} end
CallTableGlobal = NewCallTable()
function CallTableGlobal:Move() end

-- A copy of mixins is a class of its own.
CallMixinBase = {}
function CallMixinBase:Base() end
CallMixinGlobal = CreateFromMixins(CallMixinBase)
function CallMixinGlobal:Move() end
