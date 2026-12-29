---@diagnostic disable: unused-local, unused-function, duplicate-set-field
-- The values a function reads from its `...` have the type its `@param ...` declares.

---@class DfBox<T>
---@field item T

---@param ... DfRow
local function reads(...)
	local first, second = ...
	--    ^ hover: (local) first: DfRow {
	--           ^ hover: (local) second: DfRow {
	local grouped = (...)
	--    ^ hover: (local) grouped: DfRow {
	local list = { ... }
	--    ^ hover: (local) list: DfRow[]
	local entry = list[1]
	--    ^ hover: (local) entry: DfRow {
	local packed = { n = select("#", ...), ... }
	local count = packed.n
	--    ^ hover: (local) count: number
	for _, row in ipairs({ ... }) do
		local id = row.id
		--    ^ hover: (local) id: number
	end
	first = nil
	first, second = ...
	return first, second
	--     ^ hover: (local) first: DfRow {
end

---@param ... DfRow
local function selects(...)
	local count = select("#", ...)
	--    ^ hover: (local) count: number
	for i = 1, count do
		local row = select(i, ...)
		--    ^ hover: (local) row: DfRow {
	end
	local third, fourth = select(3, ...)
	--    ^ hover: (local) third: DfRow {
	--           ^ hover: (local) fourth: DfRow {
	local last = select(-1, ...)
	--    ^ hover: (local) last: DfRow {
	return (select(1, ...))
end

---@param ... DfBox<DfRow>
local function boxes(...)
	local _, box = ...
	local id = box.item.id
	--    ^ hover: (local) id: number
	local listed = ({ ... })[1].item
	--    ^ hover: (local) listed: DfRow {
	local selected = select(2, ...).item
	--    ^ hover: (local) selected: DfRow {
end

---@generic T
---@param ... T
---@return T
local function generic(...)
	local value = ...
	--    ^ hover: (local) value: T
	return value
end

---@param ... string?
local function optional(...)
	local text = ...
	--    ^ hover: (local) text: string?
end

-- A function has its own `...`: one without a type is not the outer function's.
---@param ... DfRow
local function outer(...)
	local function inner(...)
		local value = ...
		--    ^ hover: (local) value: ?
	end
	inner(...)
end

-- A callback's `...`, as its named parameters.
---@class DfSink
---@field write? fun(...: number)
local sink = {}
---@param cb fun(name: string, ...: number)
local function register(cb) end
register(function(name, ...)
	local value = ...
	--    ^ hover: (local) value: number
end)
---@type DfSink
local target = {
	write = function(...)
		local value = ...
		--    ^ hover: (local) value: number
	end,
}
target.write = function(...)
	local value = ...
	--    ^ hover: (local) value: number
end
---@param ... string
target.write = function(...)
	local value = ...
	--    ^ hover: (local) value: string
end

-- One taking fewer parameters than the type names has them in its `...`.
---@class DfWriter
---@field put? fun(row: DfRow, ...: number)
---@param cb fun(row: DfRow, ...: number)
local function registerRow(cb) end
---@param writer DfWriter
local function shorter(writer)
	writer.put = function(...)
		local row = ...
		--    ^ hover: (local) row: ?
	end
	registerRow(function(...)
		local row = ...
		--    ^ hover: (local) row: ?
	end)
	registerRow(function(row, first, ...)
		local rest = ...
		--    ^ hover: (local) rest: number
	end)
end

-- An override's `...`.
---@class DfBase
local Base = {}
---@param ... number
function Base:Add(...) end
---@class DfDerived: DfBase
local Derived = {}
function Derived:Add(...)
	local value = ...
	--    ^ hover: (local) value: number
end

---@param ... DfRow
local function checked(...)
	local row = ...
	print(row.name)
	--        ^ diag: undefined-field
end
return reads, selects, boxes, generic, optional, outer, shorter, checked
