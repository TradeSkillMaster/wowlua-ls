-- Writes through a variable a call's result types are checked against the declared
-- fields, like those through a variable declared `---@type`.
---@diagnostic disable: create-global, duplicate-set-field

---@class Gauge
---@field level number
---@field label string
---@field owner string!
---@field spare number?
---@field mode "on"|"off"
---@field OnChange fun(level: number)
local Gauge = {}

---@return Gauge
function MakeGauge() return Gauge end

---@return Gauge?
function FindGauge() return Gauge end

local made = MakeGauge()
made.level = "text"
--           ^ diag: field-type-mismatch
made.level = nil
--           ^ diag: field-type-mismatch
made.level = 5
made.spare = nil
made.owner = nil
made.mode = "off"
made.mode = "other"
--          ^ diag: field-type-mismatch
made.OnChange = function(level) print(level) end
made["label"] = 4
--              ^ diag: field-type-mismatch
---@type string
made.level = "text"
-- Not declared: a new field, not a mismatch.
made.extra = "text"
--   ^ diag: inject-field
made.extra = "other"

local function useFound()
	local found = FindGauge()
	if not found then return end
	found.label = 4
	--            ^ diag: field-type-mismatch
	found.label = "text"
end

-- A union's write takes what any of its classes does.
---@class Meter
---@field level string
---@return Gauge|Meter
function MakeEither() return Gauge end
local either = MakeEither()
either.level = "text"
either.level = 5
either.level = true
--             ^ diag: field-type-mismatch
---@type Gauge|Meter
local declared = Gauge
declared.level = "text"
declared.level = 5
declared.level = true
--               ^ diag: field-type-mismatch

-- One class may clear the field (`T!`), or only set it in code.
---@class Dial
---@field owner string
---@field size number
---@class Panel
---@field owner string!
local Panel = {}
function Panel:Init()
	self.size = {}
	--   ^ diag: inject-field
end
---@return Dial|Panel
function MakeDialOrPanel() return Panel end
local either2 = MakeDialOrPanel()
either2.owner = nil
either2.size = {}
either2.owner = 5
--              ^ diag: field-type-mismatch

-- A class's type parameter takes what binds it.
---@class Slot<T>
---@field value T
---@return Slot<number>
function MakeSlot() return { value = 1 } end
local slot = MakeSlot()
slot.value = 2
local function fillSlot(value)
	local filled = MakeSlot()
	if value then filled.value = value end
	return value
	--     ^ hover: (param) value: ?
end

-- An unannotated parameter written to the field takes the declared type.
local function rename(text)
	local gauge = MakeGauge()
	gauge.label = text
	return "gauge " .. text
	--                  ^ hover: (param) text: string
end

-- Written through a union, it may be what any of the classes takes.
local function relevel(level)
	local gauge = MakeEither()
	gauge.level = level
	return level .. "%"
	--     ^ hover: (param) level: string | number
end

-- A `---@type` on one frame's field declares nothing for the file's other frames.
local function makeRow()
	local row = CreateFrame("Button")
	---@type FontString
	row.label = row:CreateFontString()
	---@type number?
	row.count = nil
	return row
end
local function makeSwatch()
	local swatch = CreateFrame("Button")
	swatch.label = "Color"
	swatch.count = { 1, 1, 1 }
	return swatch
end
-- Nor for one held in a variable declared `---@type`.
---@type Frame
local header = CreateFrame("Frame")
---@type Frame
local footer = CreateFrame("Frame")
---@type FontString?
header.caption = nil
footer.caption = "Total"

-- A data object's icon is a path or a file ID.
local broker = LibStub("LibDataBroker-1.1"):NewDataObject("Gauge", { type = "data source", text = "0" })
broker.icon = 134400
broker.icon = "Interface\\Icons\\INV_Misc_Map_01"
broker.icon = true
--            ^ diag: field-type-mismatch

-- A default set under an `or` leaves no `nil`.
---@param level number?
---@param show boolean
---@param label string|false|nil
local function setLevel(level, show, label)
	if not show or not level then level = 0 end
	if (show or label == nil) then label = "" end
	local gauge = MakeGauge()
	gauge.level = level
	--            ^ hover: (param) level: number
	return label
	--     ^ hover: (param) label: string | false
end

-- Past a loop that may not run, the `nil` from before it stands.
---@param levels number[]
local function highest(levels)
	local best = nil
	for _, level in ipairs(levels) do
		if not best or level > best then best = level end
	end
	return best
	--     ^ hover: (local) best: number?
end
print(highest, useFound, rename, fillSlot, relevel, makeRow, makeSwatch, setLevel)
