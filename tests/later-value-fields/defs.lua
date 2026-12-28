-- Fields written past an assignment's last expression (`t.a, t.b = f()`): the later
-- returns of the call are written like the first.
---@diagnostic disable: create-global
local _, ns = ...

---@class ReportBase
---@field kind string
---@field size number
---@field spare string?

---@class Report: ReportBase
---@field extra number?

---@return number, number
local function pair() return 1, 2 end

-- A mixin derived from another: only one method assigns, the other resets.
PickerBaseMixin = {}
function PickerBaseMixin:Clear() end
PickerMixin = CreateFromMixins(PickerBaseMixin)

function PickerMixin:FindLine(position)
	local bestIndex, bestLine
	for line, index in ipairs({ 3, 4 }) do
		if index == position then return index, line end
		bestIndex, bestLine = index, line
	end
	return bestIndex, bestLine
end

function PickerMixin:Down(position)
	self.pickedIndex, self.pickedLine = self:FindLine(position)
	self.width, self.height = pair()
end

function PickerMixin:Reset()
	self.pickedIndex, self.pickedLine = nil, nil
end

function PickerMixin:Update()
	print(self.width, self.height)
	--         ^ hover: (field) width: number
	--                     ^ hover: (field) height: number
	print(self.pickedIndex, self.pickedLine)
	--         ^ hover: (field) pickedIndex: number?
	--                           ^ hover: (field) pickedLine: number?
	-- The first value and the later one agree through a local, too.
	local height = self.height
	--    ^ hover: (local) height: number
	if self.pickedLine then
		print(math.max(self.pickedLine, 1))
	end
	return height
end

-- A table of the addon namespace, and a frame.
ns.Bounds = {}
function ns.Bounds:Measure() self.left, self.right = pair() end
function ns.Bounds:Read() return self.left, self.right end
--                                    ^ hover: (field) left: number
--                                               ^ hover: (field) right: number
ns.lowest, ns.highest = pair()
print(ns.highest)
--       ^ hover: (field) highest: number
local frame = CreateFrame("Frame")
frame.first, frame.second = pair()
print(frame.first, frame.second)
--          ^ hover: (field) first: number
--                       ^ hover: (field) second: number

-- Through a deep path, and a receiver the build doesn't know yet.
local host = { inner = {} }
host.inner.low, host.inner.high = pair()
print(host.inner.low, host.inner.high)
--               ^ hover: (field) low: number
--                               ^ hover: (field) high: number
local made = CreateFromMixins(PickerBaseMixin)
made.near, made.far = pair()
print(made.near, made.far)
--         ^ hover: (field) near: number
--                    ^ hover: (field) far: number

-- Later values of `...`: fields like the first.
function PickerMixin:SetNames(...) self.firstName, self.secondName = ... end
function PickerMixin:Names() return self.firstName, self.secondName end

-- A type written over the assignment goes to the targets by position.
function PickerMixin:Configure(raw)
	---@type string, boolean
	self.label, self.enabled = raw:Get()
end
function PickerMixin:Config() return self.label, self.enabled end
--                                        ^ hover: (field) label: string
--                                                    ^ hover: (field) enabled: boolean

-- A write that reads the field it writes keeps the other write's type.
---@param id number?
---@return number?
local function nextId(id) return id end
function PickerMixin:Advance() self.id = nextId(self.id) end
function PickerMixin:Forget() self.id = nil end
function PickerMixin:Id() return self.id end
--                                    ^ hover: (field) id: number?

-- A field assigned a value nothing types and reset could hold anything, whichever
-- comes first.
---@param n number
local function needsNumber(n) return n end
function PickerMixin:SetOwner(owner) self.owner = owner end
function PickerMixin:ClearOwner() self.owner = nil end
function PickerMixin:Describe()
	local owner = self.owner
	--    ^ hover: (local) owner: any?
	needsNumber(self.owner)
	needsNumber(owner)
	--          ^ hover: (local) owner: any?
	return { owner = owner, title = self.owner or "none" }
end
function PickerMixin:ClearTarget() self.target = nil end
function PickerMixin:SetTarget(target) self.target = target end
function PickerMixin:Target() return needsNumber(self.target) end
--                                                    ^ hover: (field) target: any

-- A field a parent class declares keeps its declared type, whatever is written.
---@param report Report
local function fill(report)
	report.kind, report.size, report.spare = UnknownParse()
	--                                       ^ diag: undefined-global
	return report.size, report.spare
	--            ^ hover: (field) size: number
	--                         ^ hover: (field) spare: string?
end
---@return string, string
local function names() return "a", "b" end
---@param report Report
local function misfill(report)
	report.kind, report.size = names()
	--                         ^ diag: field-type-mismatch
	return report.size
	--            ^ hover: (field) size: number
end
print(fill, misfill)

-- A field nothing has typed yet beside its reset, read inside a long chain of calls.
local label = { text = nil }
function label:SetText(text)
	self.text = text
end
function label:Plain()
	local text = tostring(self.text):gsub("a", "b"):gsub("c", "d"):gsub("e", "f"):gsub("g", "h"):gsub("i", "j"):gsub("k", "l"):lower()
	--    ^ hover: (local) text: string
	return text
end

---@class Builder
local Builder = {}
---@return self
function Builder:Set(value) print(value) return self end
---@return Builder
local function newBuilder(owner) print(owner) return Builder end
local private = { manager = nil }
local function setManager(value) private.manager = value end
local function build()
	return newBuilder(private.manager):Set(1):Set(2):Set(3):Set(4):Set(5):Set(6):Set(7):Set(8):Set(9):Set(10)
end
local built = build()
--    ^ hover: (local) built: Builder
print(label, setManager, built)

-- What was made of the read before the write was typed takes the write's type too.
local cache = { size = nil }
function cache:Shown() return self.size or "none" end
function cache:Fill() self.size = pair() end
function cache:Clear() self.size = nil end
local shown = cache:Shown()
--    ^ hover: (local) shown: number | string
print(shown)
