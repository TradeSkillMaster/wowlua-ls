-- Overrides of the game's own methods, and of a mixin's.
---@diagnostic disable: unused-local, create-global

---@class OvpButton: Button
local OvpButton = {}
function OvpButton:SetText(text)
    local t = text
    --        ^ hover: (param) text: string?
end
-- The overload `SetPoint(point, x, y)` takes another type for `relativePoint`, and
-- leaves out the ones past it.
function OvpButton:SetPoint(point, relativeTo, relativePoint, offsetX, offsetY)
    --             ^ hover: (method) function OvpButton:SetPoint(\n  point: FramePoint,\n  relativeTo?: any,\n  relativePoint,\n  offsetX?: uiUnit,\n  offsetY?: uiUnit\n)
end
-- The overloads naming a script's handler type narrow what `SetScript` declares.
function OvpButton:SetScript(scriptType, handler)
    --             ^ hover: (method) function OvpButton:SetScript(scriptType: ScriptButton, handler: function?)
end
OvpButton:SetPoint("CENTER", 0, 0)
OvpButton:SetPoint("CENTER")
OvpButton:SetScript("OnClick", nil)
OvpButton:SetText({})
--                ^ diag: type-mismatch

OvpBaseMixin = {}
---@param frame Frame
---@param data {id: number}
function OvpBaseMixin:Init(frame, data) end

OvpDerivedMixin = CreateFromMixins(OvpBaseMixin)
function OvpDerivedMixin:Init(frame, data)
    --                   ^ hover: (method) function OvpDerivedMixin:Init(frame: Frame, data: {id: number})
    local id = data.id
    --    ^ hover: (local) id: number
end
OvpDerivedMixin:Init(5, { id = 1 })
--                   ^ diag: type-mismatch

-- A check that ends in an error isn't one for a parameter that may be missing.
OvpStrictMixin = CreateFromMixins(OvpBaseMixin)
function OvpStrictMixin:Init(frame, data)
    --                  ^ hover: (method) function OvpStrictMixin:Init(frame: Frame, data?: {id: number})
    if not frame then
        error("Init(frame, data): no frame")
    end
    if not data then return end
end
