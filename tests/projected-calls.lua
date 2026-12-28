---@diagnostic disable: unused-local, missing-return, undefined-field

-- What `select` and `pcall` give is what the call they stand for returns, its generics
-- bound by that call's own receiver and arguments.

---@class PcRow
---@field name string
---@field count number

---@class PcQuery<T>
local PcQuery = {}

---@generic K: keyof T
---@param key K
---@return T[K]
function PcQuery:First(key) end

---@generic K: keyof T
---@param key K
---@return T[K][]
function PcQuery:List(key) end

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function PcQuery:Values(...) end

---@return number, T
function PcQuery:Pair() end

---@return self
function PcQuery:Where() end

---@type PcQuery<PcRow>
local query
---@type PcQuery
local bare

---@generic T
---@param x T
---@return T, T[]
local function wrap(x) end

---@generic T
---@param list T[]
---@param fn fun(v: T): boolean
---@return T?
local function find(list, fn) end

---@return string, number
local function plain() end

-- ── select ──────────────────────────────────────────────────────────────────
local first = select(1, query:First("name"))
--    ^ hover: (local) first: string
local list = select(1, query:List("name"))
--    ^ hover: (local) list: string[]
local v1, v2 = select(1, query:Values("name", "count"))
--    ^ hover: (local) v1: string
--        ^ hover: (local) v2: number
local second = select(2, query:Values("name", "count"))
--    ^ hover: (local) second: number
local row = select(2, query:Pair())
--    ^ hover: (local) row: PcRow
local w1, w2 = select(1, wrap(5))
--    ^ hover: (local) w1: number
--        ^ hover: (local) w2: number[]
local wrapped = select(2, wrap("a"))
--    ^ hover: (local) wrapped: string[]
local past = select(4, wrap("a"))
--    ^ hover: (local) past: nil
local nested = select(1, select(1, query:First("count")))
--    ^ hover: (local) nested: number
local inTable = { value = select(1, query:First("name")) }
local value = inTable.value
--    ^ hover: (local) value: string
local num = select(2, plain())
--    ^ hover: (local) num: number

-- The receiver's own type arguments come along.
local chained = select(1, query:Where()):First("name")
--    ^ hover: (local) chained: string

-- Nothing binds `T`.
local unboundList = select(1, bare:List("name"))
--    ^ hover: (local) unboundList: any[]
local unbound = { value = select(1, bare:First("name")) }
local unboundValue = unbound.value
--                           ^ hover: (field) value: any

-- ── pcall ───────────────────────────────────────────────────────────────────
local ok1, names = pcall(query.List, query, "name")
--         ^ hover: (local) names: string[] | string
if ok1 then
	print(names)
	--    ^ hover: (local) names: string[]
else
	print(names)
	--    ^ hover: (local) names: string
end
local ok2, count = pcall(query.First, query, "count")
if ok2 then print(count) end
--                ^ hover: (local) count: number
local ok3, a, b = pcall(query.Values, query, "name", "count")
--            ^ hover: (local) b: number?
if ok3 then print(b) end
--                ^ hover: (local) b: number
local ok4, w3, w4 = pcall(wrap, 5)
if ok4 then print(w3, w4) end
--                ^ hover: (local) w3: number
--                    ^ hover: (local) w4: number[]
local ok5, found = pcall(find, { "a" }, function(v) return v == "a" end)
--                                               ^ hover: (param) v: string
if ok5 then print(found) end
--                ^ hover: (local) found: string?
local viaBoth = select(2, pcall(query.List, query, "count"))
--    ^ hover: (local) viaBoth: number[] | string

-- The arguments of the call `pcall` makes are checked once.
pcall(query.List, 5, "name")
--                ^ diag: type-mismatch

-- Through a function that only passes the call on.
local function safeValues() return pcall(query.Values, query, "name", "count") end
local ok6, c, d = safeValues()
if ok6 then print(c, d) end
--                ^ hover: (local) c: string
--                   ^ hover: (local) d: number
local function firstName() return select(1, query:First("name")) end
local viaFunction = firstName()
--    ^ hover: (local) viaFunction: string

-- ── Unannotated functions ───────────────────────────────────────────────────
local function either(flag)
	if flag then return 1 end
	return "a"
end
local e1 = select(1, either(true))
--    ^ hover: (local) e1: number | string
local ok7, e2 = pcall(either, true)
if ok7 then print(e2) end
--                ^ hover: (local) e2: number | string

-- One whose value is unknown still leaves the error message.
local function unknown(x) return x.y.z end
local ok8, message = pcall(unknown, {})
if not ok8 then print(message) end
--                    ^ hover: (local) message: string
