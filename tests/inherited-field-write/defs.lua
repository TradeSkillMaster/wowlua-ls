-- A write to a field a parent class declares is one of that field: the declared type
-- stands and the value is checked against it. Here the classes are this file's own.
---@class Shape
---@field kind string
---@field size number
---@field note string?
---@field OnDraw? fun(self: Shape, scale: number)
---@field protected secret number
local Shape = {}

---@class Square: Shape
---@field side number
local Square = {}

---@class Tile: Square
local Tile = {}

function Square:Set(raw)
	self.kind = raw
	self.size = "text"
	--          ^ diag: field-type-mismatch
	self.note = nil
	self.secret = 5
	self.extra = 1
	--   ^ diag: inject-field
end

function Square:Read()
	local kind, size, note = self.kind, self.size, self.note
	--    ^ hover: (local) kind: string
	--          ^ hover: (local) size: number
	--                ^ hover: (local) note: string?
	print(self.extra)
	--         ^ hover: (field) extra: number
	return kind, size, note
end

-- Two levels up.
function Tile:Set()
	self.size = "text"
	--          ^ diag: field-type-mismatch
	self.side = 4
	print(self.size, self.side)
	--         ^ hover: (field) size: number
	--                    ^ hover: (field) side: number
end

-- A handler still takes its parameters from the declaration, and a method defined on
-- the class is the class's own.
function Square:Hook()
	self.OnDraw = function(shape, scale) print(shape, scale) end
	--                                                ^ hover: (param) scale: number
end
function Tile:OnDraw() return 1 end
local drawn = Tile:OnDraw()
--    ^ hover: (local) drawn: number

-- A type written on the assignment is the class's own.
function Tile:Retype(raw)
	---@type string
	self.note = raw
end

---@return Square
function MakeSquare() return Square end
--       ^ diag: create-global
print(Shape, drawn)

-- A table, a function or an unknown type can be more than the parent declares of it: the
-- value written gives the class a field of its own.
---@class Holder
---@field frame Frame
---@field owner Shape?
---@field items table
---@field raw any
---@field state "on"|"off"
---@field count number
---@field total number
local Holder = {}

---@return string
local function label() return "text" end

print(Holder)
---@class ButtonHolder: Holder
local ButtonHolder = {}

function ButtonHolder:Init()
	self.frame = CreateFrame("Button")
	self.owner = Tile
	self.items = { first = 1 }
	self.raw = "text"
	self.state = "off"
	self.count = label()
	--           ^ diag: field-type-mismatch
	---@type string
	self.total = label()
	self.frame:SetText("text")
	print(self.frame, self.owner, self.items.first, self.raw, self.state, self.count, self.total)
	--         ^ hover: (field) frame: Button
	--                     ^ hover: (field) owner: Tile
	--                                       ^ hover: (field) first: number
	--                                                   ^ hover: (field) raw: string
	--                                                             ^ hover: (field) state: "on" | "off"
	--                                                                         ^ hover: (field) count: number
	--                                                                                     ^ hover: (field) total: string
end

-- A built-in class declares its fields as well.
---@class LabelWidget: AceGUIWidget
local LabelWidget = {}

function LabelWidget:Init()
	self.width = true
	--           ^ diag: field-type-mismatch
	self.height = label()
	print(self.width, self.height)
	--         ^ hover: (field) width: string | number | false | nil
	--                     ^ hover: (field) height: string | number | nil
end
