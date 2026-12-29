-- A `---@type` on a write declares the field where the write goes through the table
-- itself, and nothing where that is one value of its class (`field_write_casts_and_functions`).
---@diagnostic disable: create-global, duplicate-set-field

-- `self` in an object's methods.
local timer = CreateFrame("Frame")
function timer:Start(seconds)
	self.remaining = seconds ---@type number?
	self.state = "running" ---@type "running"|"stopped"
end
function timer:Stop()
	self.remaining = "none"
	--               ^ diag: field-type-mismatch
	self.state = "stoped"
	--           ^ diag: field-type-mismatch
end

-- `self` a dot function takes as a parameter.
---@class Gauge
---@field id number
Gauge = {}
---@param self Gauge
function Gauge.Load(self)
	self.mode = nil ---@type string?
end
function Gauge:SetMode()
	self.mode = 5
	--          ^ diag: field-type-mismatch
end

-- A mixin a call builds.
RowBase = {}
RowMixin = CreateFromMixins(RowBase)
function RowMixin:OnLoad()
	self.mode = nil ---@type string?
end
function RowMixin:SetMode()
	self.mode = 5
	--          ^ diag: field-type-mismatch
end

-- A class of another file, opened again.
Shelf = Shelf or {}
---@type number
Shelf.total = 0
Shelf.total = "none"
--            ^ diag: field-type-mismatch
function Shelf:Clear()
	self.total = "none"
	--           ^ diag: field-type-mismatch
end

-- The object a field holds is one frame of many.
local Dock = {}
function Dock:Init()
	self.frame = CreateFrame("Frame")
	local frame = self.frame
	---@type FontString?
	frame.caption = nil
end
function Dock:Other()
	local other = CreateFrame("Frame")
	other.caption = "Other"
end
print(timer, Dock)
