---@diagnostic disable: unused-local, unused-function, missing-fields, undefined-global
-- An unannotated parameter of a function written where a type declares one takes the
-- type the declaration gives its position.

---@param view DfView
---@param sub DfTable
local function fields(view, sub)
	view.onClick = function(row, button) return row, button end
	--                      ^ hover: (param) row: DfRow {
	--                           ^ hover: (param) button: string
	view.onLeave = function(row, i) return row, i end
	--                           ^ hover: (param) i: number
	view.child.onClick = function(row) return row.id end
	--                                            ^ hover: (field) id: number
	view["onClick"] = function(row) return row.id end
	--                                         ^ hover: (field) id: number
	-- A `self` is the object the function is written on, not the class declaring it.
	sub.onEnter = function(self, row) return self.height, row.id end
	--                                            ^ hover: (field) height: number
	--                                                        ^ hover: (field) id: number
end

---@param view DfView
local function elements(view, name)
	view.handlers.show = function(row) return row.id end
	--                                            ^ hover: (field) id: number
	view.handlers[name] = function(row) return row.id end
	--                                             ^ hover: (field) id: number
	view.hooks[1] = function(row) return row.id end
	--                                       ^ hover: (field) id: number
	view.hooks = { function(row) return row.id end }
	--                                      ^ hover: (field) id: number
end

-- Its own annotation, and a type that doesn't say which function it is, win.
---@param view DfView
local function untyped(view)
	---@param row string
	view.onClick = function(row) return row end
	--                      ^ hover: (param) row: string
	view.either = function(value) return value end
	--                     ^ hover: (param) value: ?
	view.loose = function(value) return value end
	--                    ^ hover: (param) value: ?
	-- More parameters than declared.
	view.onLeave = function(row, i, extra) return extra end
	--                              ^ hover: (param) extra: ?
end

local function literals()
	---@type DfSpec
	local view = {
		onClick = function(row) return row.id end,
		--                                 ^ hover: (field) id: number
		child = { onLeave = function(row, i) return i end },
		--                                ^ hover: (param) i: number
		handlers = { show = function(row) return row.id end },
		--                                           ^ hover: (field) id: number
		hooks = { function(row) return row.id end },
		--                                 ^ hover: (field) id: number
	}
	return view
end

local function locals()
	---@type fun(row: DfRow): number
	local get = function(row) return row.id end
	--                                   ^ hover: (field) id: number
	---@type DfHandler
	local handler
	handler = function(row, i) return row.id + i end
	--                                    ^ hover: (field) id: number
	---@type DfHandler?
	local either = get and function(row) return row.id end
	--                                              ^ hover: (field) id: number
	return get, handler, either
end

---@return fun(row: DfRow): number
---@return DfSpec
local function returned()
	return function(row) return row.id end, { onClick = function(row) return row.id end }
	--                              ^ hover: (field) id: number
	--                                                                           ^ hover: (field) id: number
end

---@param list DfList<DfRow>
---@param tree DfTree<DfRow>
local function generic(list, tree)
	list.each = function(item, i) return item.id end
	--                                        ^ hover: (field) id: number
	--                         ^ hover: (param) i: number
	list.sorters.byId = function(a, b) return a.id < b.id end
	--                                          ^ hover: (field) id: number
	tree.each = function(item) return item.id end
	--                                     ^ hover: (field) id: number
	tree.onSelect = function(self, item) return self.root, item.id end
	--                                               ^ hover: (field) root: DfRow {
	--                                                          ^ hover: (field) id: number
	DfSetList({ each = function(item) return item.id end })
	--                                            ^ hover: (field) id: number
end

-- The type is one the function's code is checked by.
---@param view DfView
local function checked(view)
	view.onClick = function(row) return row.name end
	--                                      ^ diag: undefined-field
end

-- A method defined on the class is what the declaration describes, and stays as written.
function DfView.onLeave(row, i) return i end
--                           ^ hover: (param) i: ?

---@class DfOwn
---@field Run fun(self: DfOwn, count: number)
local Own = {}
function Own:Run(count) return count end
--               ^ hover: (param) count: ?

-- A table or an `and`/`or` holding the functions, written to a field or returned.
---@param list DfList<DfRow>
---@param spec DfSpec
---@param cached function?
local function written(list, spec, cached)
	list.sorters = { byId = function(a, b) return a.id < b.id end }
	--                                              ^ hover: (field) id: number
	spec.onClick = function(row) return row.id end
	---@diagnostic disable-next-line: duplicate-set-field
	spec.onClick = cached or function(row) return row.id end
	--                                                ^ hover: (field) id: number
end
---@return DfList<DfRow>
local function returnedList()
	---@diagnostic disable-next-line: return-mismatch
	return { each = function(item) return item.id end }
	--                                         ^ hover: (field) id: number
end

-- On an object of a generic class, a method's other parameters are still inherited.
---@class DfHandler2<T>
local Handler = {}
---@param item T
---@param count number
function Handler:OnItem(item, count) end
---@class DfSubHandler<T>: DfHandler2<T>
local SubHandler = {}
---@param handler DfSubHandler<DfRow>
local function overridden(handler)
	handler.OnItem = function(self, item, count) return count end
	--                                                  ^ hover: (param) count: number
end

-- An addon's own iterator over constants walks them.
local function constants()
	for name in DfWalk(DfKind) do
		return name
		--     ^ hover: (local) name: string
	end
	for name, value in DfWalk(DfConstants) do
		return name, value
		--     ^ hover: (local) name: string
		--           ^ hover: (local) value: number
	end
end

-- An iterator called with an object doesn't walk its fields.
---@param row DfRow
local function parents(row)
	for parent in coroutine.wrap(function() end), row do
		return parent
		--     ^ hover: (local) parent: ?
	end
	for parent in DfWalk(row) do
		return parent
		--     ^ hover: (local) parent: ?
	end
end
return fields, elements, untyped, literals, locals, returned, generic, checked, written, returnedList, overridden, constants, parents
