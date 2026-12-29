-- What a function written on one value of a class says of the class's other values, and
-- on the class's table of later writes (`field_write_casts_and_functions`).
---@diagnostic disable: create-global, duplicate-set-field, inject-field

-- One that takes or returns other than the declaration says, called on its own value and
-- on another.
---@type Panel
local typed = MakePanel()
function typed:Refresh(force) print(self.title, force) end
function typed:Select() print(self.title) end
function typed:GetText() return self.title, 5 end
function typed:GetRegion() return CreateFrame("Button") end
typed:Refresh(true)
typed:Select()
function typed:Open()
	self:Refresh(true)
	local text, size = self:GetText()
	print(text, size)
	self:GetRegion():Click()
end

local called = MakePanel()
function called:Refresh(force) print(self.title, force) end
function called:Select() print(self.title) end
function called:GetText() return self.title, 5 end
function called:GetRegion() return CreateFrame("Button") end
called:Refresh(true)
called:Select()
function called:Open()
	self:Refresh(true)
	local text, size = self:GetText()
	print(text, size)
	self:GetRegion():Click()
end

local other = MakePanel()
other:Refresh()
other:Select(5)

-- One with `@param`s of its own is what callers are typed by, not a vaguer declaration.
---@type PlateAddon
local Addon = MakePlateAddon()
---@param plate Plate
---@param added boolean
function Addon.Check(plate, added) print(plate, added) end
function Addon.Update(plate)
	local unit = plate.unit
	--    ^ hover: (local) unit: PlateUnit {
	Addon.Check(plate, false)
	return unit
end
-- One without takes nothing from the declaration.
function Addon.Reset(plate) print(plate) end
function Addon.Clear(plate)
	local unit = plate.unit
	--    ^ hover: (local) unit: PlateUnit {
	Addon.Reset(plate)
	return unit
end

-- A method the file defines on its class, and again on one value of it.
---@class Label
local Label = {}
---@return Label
local function newLabel() return Label end
---@param name string
---@param size number
function Label:SetName(name, size) print(name, size) end
---@type Label
local short = newLabel()
---@param name string
function short:SetName(name) print(name) end
short:SetName("a")
local long = newLabel()
long:SetName("a", 1)

-- Defined on the class's own table, the declaration still checks later writes.
local _, ns = ...
local Api = ns.FieldWriteApi
function Api.GetCount() return 1 end
Api.GetCount = nil
--             ^ diag: field-type-mismatch

-- A record a call returns keeps the type it had.
local function newRecord() return { handler = "name" } end
local record = newRecord()
if math.random() > 0.5 then
	record.handler = function() return 1 end
end
print(record.handler)
--           ^ hover: (field) handler: string | fun(): number
