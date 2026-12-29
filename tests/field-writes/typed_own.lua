-- The same writes through variables declared `---@type`, to a class of this file
-- (`field_writes` checks that the files differ only down to the line).
---@diagnostic disable: inject-field, duplicate-set-field, create-global
---@class Knob
---@field level number
---@field owner string!
---@field anything any
---@field OnChange fun(level: number)
---@field OnReset? fun(level: number)
local Knob = {}
---@return Knob
local function MakeKnob() return Knob end
---@type Knob
local one = MakeKnob()
---@type Knob
local two = MakeKnob()
---@type Knob
local own = MakeKnob()
-- ───────────────────────────────────────────────────────────────────────────

-- A function assigned to the field takes its parameters from the declared type, and one
-- defined there (`function t.f()`) where the field may go unset. Either leaves the
-- declaration to the class's other values.
one.OnChange = function(level) print(level) end
--                                    ^ hover: (param) level: number
two.OnChange = function(level) print(level) end
--                                    ^ hover: (param) level: number
two.OnChange = 5
--             ^ diag: field-type-mismatch
function own.OnReset(level) print(level) end
--                                 ^ hover: (param) level: number
own.OnReset = 5
--            ^ diag: field-type-mismatch
two.OnReset = 5
--            ^ diag: field-type-mismatch
two.OnReset = nil
local function inFunction()
	one.OnChange = function(level) print(level) end
	--                                    ^ hover: (param) level: number
	function own.OnChange(level) print(level) end
	--                                  ^ hover: (param) level: ?
	one.OnChange = nil
	--             ^ diag: field-type-mismatch
	own.OnChange = nil
	--             ^ diag: field-type-mismatch
end

-- A `---@type` on one value's write declares nothing for the others: neither over the
-- type the class declares nor for a field it doesn't.
---@type string
one.level = "high"
two.level = 5
two.level = "high"
--          ^ diag: field-type-mismatch
---@type string?
one.title = nil
two.title = 5
---@type fun(size: string)
one.onSize = function(size) print(size) end
--                                ^ hover: (param) size: string
two.onSize = function(size) print(size) end
--                                ^ hover: (param) size: ?
two.onSize = 5
local function castInFunction()
	---@type string?
	one.anything = nil
	two.anything = 5
	one.note = nil ---@type string?
	two.note = 5
end

-- One the class declares nothing of takes any value.
one.extra = 1
two.extra = "text"
one.act = function(level) print(level) end
--                              ^ hover: (param) level: ?
two.act = 5

-- `T!` takes a reset.
one.owner = nil
two.owner = 5
--          ^ diag: field-type-mismatch
two["level"] = "high"
--             ^ diag: field-type-mismatch

-- An unannotated parameter written to the field takes its type.
local function setLevel(level)
	one.level = level
	return "level " .. level
	--                 ^ hover: (param) level: number
end

-- The visibility written on a write is the field's.
---@private
one.hidden = 3
-- ^ diag: access-private
print(two.hidden)
--        ^ diag: access-private

-- A flavor check kept in a field narrows as the field does.
one.isRetail = WOW_PROJECT_ID == WOW_PROJECT_MAINLINE
if one.isRetail then print(GetSpellInfo(5)) end
print(inFunction, castInFunction, setLevel)
