---@diagnostic disable: unused-local
-- What the files don't show isn't reported missing; what they define is checked.
local Lib = _G["OpenCallLib"]
Lib:Core()
Lib:Percent(1, "x")
--             ^ diag: type-mismatch
Lib.Math.Percent("x")
--               ^ diag: type-mismatch
OpenObject:Added()
OpenObject:Embedded()
print(OpenButton.param, OpenButton.cfg)
OpenButton:Hide()

-- A method the global defines replaces its frame's.
CallOverride:Hide("x")
--           ^ hover: (method) function CallOverride:Hide(extra: number)  def: external
--                ^ diag: type-mismatch
local shown = CallOverride:Show(true)
--    ^ hover: (local) shown: string
CallOverride:Raise()

-- Another `$parentText` has only its own functions.
local text = CreateFrame("Button", "$parentText", UIParent)
function text:OnlyTwo() end
text:OnlyOne()
--   ^ diag: undefined-field
