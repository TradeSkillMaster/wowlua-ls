---@diagnostic disable: unused-local, empty-block, undefined-global

-- Nothing says what the `T` of a bare `UiaQuery` is, so `T[K]` is unknown.
---@param query UiaQuery
---@param holder UiaHolder
local function bare(query, holder)
	local first = query:First("name")
	--    ^ hover: (local) first: ?  diag: unknown-local-type
	for _, plain in query:PlainIterator("name") do end
	--     ^ hover: (local) plain: any  diag: unknown-local-type
	for _, value in query:Iterator("name") do end
	--     ^ hover: (local) value: any  diag: unknown-local-type
	local list = query:List("name")
	--    ^ hover: (local) list: any[]
	local element = list[1]
	--    ^ hover: (local) element: any  diag: unknown-local-type
	local lists = query:Lists("name")
	--    ^ hover: (local) lists: any[][]
	local getter = query:ListGetter("name")
	--    ^ hover: (local) function getter()\n  -> any[]
	local map = query:Map("name")
	--    ^ hover: (local) map: table<string, any>
	local shape = query:Shape("name")
	--    ^ hover: (local) shape: {\n  n: number,\n  value: any\n}
	local member = shape.value
	--    ^ hover: (local) member: any  diag: unknown-local-type
	local box = query:Boxed("name")
	--    ^ hover: (local) box: UiaBox<any>
	local boxed = box:Get()
	--    ^ hover: (local) boxed: any  diag: unknown-local-type
	local only = query:Only("name")
	--    ^ hover: (local) only: UiaQuery<any>
	local names = query:Names()
	--    ^ hover: (local) names: any[]
	local chained = query:Where():List("name")
	--    ^ hover: (local) chained: any[]
	local picked = UiaPick(query, "name")
	--    ^ hover: (local) picked: any[]
	local returned = UiaNames(query)
	--    ^ hover: (local) returned: any[]
	local held = holder.name
	--    ^ hover: (local) held: any  diag: unknown-local-type

	-- What a matching overload returns.
	local some, rest = query:Some("name", 1)
	--    ^ hover: (local) some: any  diag: unknown-local-type
	print(rest)
	--    ^ hover: (local) rest: any[]

	-- The cases of a tuple-union, before and after a guard.
	local ok, result = query:Try("name")
	--        ^ hover: (local) result: any  diag: unknown-local-type
	if ok then
		print(result)
		--    ^ hover: (local) result: any
	end
	local okList, listOrError = query:TryList("name")
	--            ^ hover: (local) listOrError: any[] | string
	if okList then
		print(listOrError)
		--    ^ hover: (local) listOrError: any[]
	end
end

-- A type argument binds it, however deep.
---@param query UiaQuery<UiaRow>
local function bound(query)
	for _, value in query:Iterator("name") do end
	--     ^ hover: (local) value: string
	local list = query:List("name")
	--    ^ hover: (local) list: string[]
	local lists = query:Lists("name")
	--    ^ hover: (local) lists: string[][]
	local getter = query:ListGetter("name")
	--    ^ hover: (local) function getter()\n  -> string[]
end

-- In a generic function, `T` is the function's own generic.
---@generic R
---@param query UiaQuery<R>
---@param row R
local function generic(query, row)
	local list = query:List("name")
	--    ^ hover: (local) list: R["name"][]
	for _, value in query:Iterator("name") do end
	--     ^ hover: (local) value: R["name"]
end

---@class UiaOwn<T>
---@field box any
local UiaOwn = {}

---@return self
function UiaOwn:Where() return self end

---@generic K: keyof T
---@param key K
---@return T[K][]
function UiaOwn:List(key) return {} end

---@generic K: keyof T
---@param key K
---@return UiaBox<T[K]>
function UiaOwn:Boxed(key) return self.box end

-- In a generic class it is open through `self`, not through another object of the class.
---@param other UiaOwn
function UiaOwn:Method(other)
	local own = self:List("name")
	--    ^ hover: (local) own: T[K][]
	local chained = self:Where():List("name")
	--    ^ hover: (local) chained: T[K][]
	local copy = self
	local copied = copy:List("name")
	--    ^ hover: (local) copied: T[K][]
	local dotted = UiaOwn.List(self, "name")
	--    ^ hover: (local) dotted: T[K][]
	local box = self:Boxed("name")
	--    ^ hover: (local) box: UiaBox<T[K]>
	local function inner()
		local captured = self:List("name")
		--    ^ hover: (local) captured: T[K][]
	end
	local others = other:List("name")
	--    ^ hover: (local) others: any[]
end

-- Also in a class inheriting it with a param of its own.
---@class UiaSorted<R>: UiaOwn<R>
local UiaSorted = {}

function UiaSorted:Method()
	local own = self:List("name")
	--    ^ hover: (local) own: T[K][]
end

---@param text string
local function show(text) end

-- A field of another file holding a bare `T[K]` value beside others is of any type, not
-- of the others' alone.
---@param view UiaView
local function readView(view)
	if view.current then show(view.current) end
	--      ^ hover: (field) current: any
	show(view.count)
	--         ^ hover: (field) count: any
end
