---@diagnostic disable: unused-local, missing-return, unused-function

---@param view NtaView
local function reads(view)
	-- ── A class with type args inside a declared type keeps them ────────────
	local fromList = view.list[1]:Get("name")
	--    ^ hover: (local) fromList: string
	local fromMap = view.map.key:Get("count")
	--    ^ hover: (local) fromMap: number
	local fromShape = view.shape.q:Get("name")
	--    ^ hover: (local) fromShape: string
	local fromNested = view.nested.first:Get("name")
	--    ^ hover: (local) fromNested: string
	local fromReturn = view.get():Get("name")
	--    ^ hover: (local) fromReturn: string
	local fromTuple = view.tuple[1]:Get("name")
	--    ^ hover: (local) fromTuple: string
	local fromDict = view.dicts["key"]:Get("name")
	--    ^ hover: (local) fromDict: string
	local element = view.list[1]
	--    ^ hover: (local) element: NtaQuery<NtaRow>
	_ = element:Get("nme")
	--              ^ diag: generic-constraint-mismatch
	_ = view.list[1]:Get("nme")
	--                   ^ diag: generic-constraint-mismatch
	_ = view.list[1]:Where():Get("")
	--                           ^ diag: generic-constraint-mismatch
	if view.shape.maybe then
		local fromMaybe = view.shape.maybe:Get("name")
		--    ^ hover: (local) fromMaybe: string
	end

	-- ── Callbacks and calls ─────────────────────────────────────────────────
	view:Each(function(query)
		local fromCallback = query:Get("name")
		--    ^ hover: (local) fromCallback: string
	end)
	local same = NtaSame(view.shape.q)
	--    ^ hover: (local) same: NtaQuery<NtaRow>
	local sameCall = NtaSame(NtaRows()):Get("name")
	--    ^ hover: (local) sameCall: string
	local firstOf = NtaFirstOf(view.list):Get("name")
	--    ^ hover: (local) firstOf: string
	local innerRow = NtaInner(view.nested).name
	--    ^ hover: (local) innerRow: string

	-- ── What another file writes into a list, map or record ─────────────────
	local appended = view.appended[1]:Get("name")
	--    ^ hover: (local) appended: string
	local inserted = view.inserted[1]:Get("name")
	--    ^ hover: (local) inserted: string
	local byName = view.byName.rows:Get("name")
	--    ^ hover: (local) byName: string
	local grouped = view.grouped[1][1]:Get("name")
	--    ^ hover: (local) grouped: string

	-- ── Values with different type args have none known: no warning ─────────
	_ = view.mixed[1]:Get("label")
	_ = view.differing[1]:Get("label")
	_ = view.differing[2]:Get("name")
	local either = view.differing[1]
	_ = view.inherited[2]:Get("label")
	_ = view.extended[2]:Get("label")
	_ = view.records[2].query:Get("label")
	-- Another file adds to these.
	_ = view.shared[2]:Get("label")
	local shared = view.shared[1]
	--    ^ hover: (local) shared: NtaQuery
	_ = view.sharedMap[NtaKey()]:Get("label")
	_ = view.scoped[2]:Get("label")
	_ = view.assigned[2]:Get("label")
	_ = view.pushed[2]:Get("label")
	local unshared = view.unshared[1]:Get("name")
	--    ^ hover: (local) unshared: string
	-- An unrelated class adds to its own field of this name, the others to the view's.
	local namesake = view.namesake[1]:Get("name")
	--    ^ hover: (local) namesake: string
	_ = view.inBase[2]:Get("label")
	_ = view.inDerived[2]:Get("label")
	_ = view.inMixin[2]:Get("label")
end

---@param byName NtaRowsByName
---@param wrapper NtaWrapper<NtaRow>
---@param row NtaRow
local function throughClasses(byName, wrapper, row)
	local fromParent = byName["key"]:Get("name")
	--    ^ hover: (local) fromParent: string
	local fromParam = wrapper.inner.first.first.name
	--    ^ hover: (local) fromParam: string
	local fromDictOf = NtaDictOf(row):Any().first.name
	--    ^ hover: (local) fromDictOf: string
end

-- ── In one file ─────────────────────────────────────────────────────────────

local list = { NtaRows() }
--    ^ hover: (local) list: NtaQuery<NtaRow>[]
local fromLiteral = list[1]:Get("name")
--    ^ hover: (local) fromLiteral: string
local keyed = { rows = NtaRows(), NtaRows() }
--    ^ hover: (local) keyed: NtaQuery<NtaRow>[]
local fromKeyed = keyed.rows:Get("name")
--    ^ hover: (local) fromKeyed: string
local fromPositional = keyed[1]:Get("name")
--    ^ hover: (local) fromPositional: string
local filled = {}
--    ^ hover: (local) filled: NtaQuery<NtaRow>[]
filled[#filled + 1] = NtaRows()
local fromFilled = filled[1]:Get("name")
--    ^ hover: (local) fromFilled: string
local differing = { NtaRows(), NtaOthers() }
--    ^ hover: (local) differing: (NtaQuery<NtaRow> | NtaQuery<NtaOther>)[]
_ = differing[1]:Get("label")
_ = differing[2]:Get("name")
local inherited = { NtaRows(), NtaInherited() }
_ = inherited[2]:Get("label")
-- Elements added after the constructor count, whichever way they are.
local extended = { NtaRows() }
--    ^ hover: (local) extended: NtaQuery[]
extended[2] = NtaOthers()
_ = extended[2]:Get("label")
local same = { NtaRows() }
--    ^ hover: (local) same: NtaQuery<NtaRow>[]
same[2] = NtaRows()
local groups = { { NtaRows() }, { NtaOthers() } }
_ = groups[2][1]:Get("label")
---@param key string
local function cached(key)
	local cache = {}
	cache[key] = cache[key] or NtaRows()
	local fromCache = cache[key]:Get("name")
	--    ^ hover: (local) fromCache: string
end
-- A value holding the list it is in.
local cyclic = {}
--    ^ hover: (local) cyclic: NtaQuery<NtaQuery<NtaQuery<table>[]>[]>[]
cyclic[1] = NtaQueryOf(cyclic)
---@param unknown NtaQuery
local function plain(unknown)
	local some = { NtaRows(), unknown }
	--    ^ hover: (local) some: (NtaQuery<NtaRow> | NtaQuery)[]
	_ = some[1]:Get("label")
end
---@param lists NtaQuery<NtaRow>[] | NtaQuery<NtaOther>[]
local function either(lists)
	_ = lists[1]:Get("label")
end

---@param value any
local function casts(value)
	local as = (value --[[@as NtaQuery<NtaRow>]]):Get("name")
	--    ^ hover: (local) as: string
	---@cast value NtaQuery<NtaRow>
	local cast = value:Get("name")
	--    ^ hover: (local) cast: string
	---@cast value NtaQuery<NtaOther>[]
	local castList = value[1]:Get("label")
	--    ^ hover: (local) castList: string
end

---@generic T
---@param queries NtaQuery<T>[]
---@param key keyof T
local function generic(queries, key)
	local query = queries[1]
	--    ^ hover: (local) query: NtaQuery<T>
	local first = queries[1].first
	--    ^ hover: (local) first: T
	return first
end
---@type NtaQuery<NtaRow>[]
local rows
local fromGeneric = generic(rows, "name").name
--    ^ hover: (local) fromGeneric: string
---@generic K, T
---@param queries table<K, NtaQuery<T>>
---@return T, K
local function anyOf(queries) end
---@type table<string, NtaQuery<NtaRow>>
local rowsByName
local anyRow, anyKey = anyOf(rowsByName)
--    ^ hover: (local) anyRow: NtaRow {\n  name: string,\n  count: number\n}
_ = anyKey
--  ^ hover: (local) anyKey: string

---@param one NtaQuery<NtaRow>
local function wantsRow(one) end
---@param many NtaQuery<NtaRow>[]
local function wantsRows(many) end
wantsRow(rows[1])
wantsRows(rows)
wantsRows({ NtaRows() })
wantsRows({ "text" })
--        ^ diag: type-mismatch
