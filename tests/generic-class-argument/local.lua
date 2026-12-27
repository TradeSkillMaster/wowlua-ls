---@diagnostic disable: unused-local, missing-return, unused-vararg

-- Everything declared in the file that uses it.

---@class PriceRow
---@field itemString string
---@field price number

---@class BagRow
---@field itemString string
---@field quantity number

---@class Table<T>
local Table = {}

---@class Map<K, V>
local Map = {}
function Map:Clear() end

---@class Query<T>
local Query = {}

---@generic U
---@param tbl Table<U>
---@return U
local function firstRow(tbl) end

---@generic V
---@param map Map<any, V>
---@return V
local function anyValue(map) end

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Query:GetFirstResult(...) end

---@generic U
---@param other Table<U>
---@param field string
---@return self<T & U>
function Query:InnerJoin(other, field) end

---@type Table<PriceRow>
local prices
local row = firstRow(prices)
--    ^ hover: (local) row: PriceRow {\n  itemString: string,\n  price: number\n}

---@type Map<string, number>
local map
local value = anyValue(map)
--    ^ hover: (local) value: number

---@type Query<BagRow>
local query
local joined = query:InnerJoin(prices, "itemString")
--    ^ hover: (local) joined: Query<BagRow & PriceRow>
local qty, price = joined:GetFirstResult("quantity", "price")
--    ^ hover: (local) qty: number
_ = price
--  ^ hover: (local) price: number
_ = joined:GetFirstResult("prce")
--                         ^ diag: generic-constraint-mismatch
_ = joined:GetFirstResult("")
--                         ^ comp: itemString, price, quantity  diag: generic-constraint-mismatch

-- ── The argument is a container of a built type ─────────────────────────────

---@class GclSchema
local Schema = {}
---@return GclSchema
function Schema.New() end
---@param name string
---@builds-field 1 number
---@return self
function Schema:AddNumber(name) end
---@return GclRows<built>
function Schema:Commit() end

---@class GclRows<T>
---@class GclRowQuery<T>
local RowQuery = {}
---@generic U
---@param rows GclRows<U>
---@return self<T & U>
function RowQuery:Join(rows) end
---@generic K: keyof T
---@param ... K
---@return ...T[K]
function RowQuery:Read(...) end

---@class GclNamedRow
---@field name string
---@type GclRowQuery<GclNamedRow>
local rowQuery
local builtRows = Schema.New():AddNumber("price"):Commit()
local joinedBuilt = rowQuery:Join(builtRows)
--    ^ hover: (local) joinedBuilt: GclRowQuery<GclNamedRow & {price: number}>
local rowName, rowPrice = joinedBuilt:Read("name", "price")
--    ^ hover: (local) rowName: string
_ = rowPrice
--  ^ hover: (local) rowPrice: number
_ = joinedBuilt:Read("prce")
--                    ^ diag: generic-constraint-mismatch

-- ── A callee's constraint, called with the caller's own generic ─────────────

---@generic R: PriceRow
---@param tbl Table<R>
---@return R
local function firstPriced(tbl) end
---@generic R: PriceRow
---@param tbl? Table<R?>
---@return R
local function firstPricedMaybe(tbl) end
---@param n number
local function wantNumber(n) end

---@generic T: PriceRow
---@param tbl Table<T>
local function inGeneric(tbl)
	local first = firstPriced(tbl)
	--    ^ hover: (local) first: PriceRow {\n  itemString: string,\n  price: number\n}
	_ = first.price
	--        ^ hover: (field) price: number
	_ = first.missing
	--        ^ diag: undefined-field
	wantNumber(first.itemString)
	--         ^ diag: type-mismatch
	_ = firstPricedMaybe(tbl).price
	--                        ^ hover: (field) price: number
	return function() return firstPriced(tbl) end
end
---@type Table<PriceRow>
local pricedRows
local fromClosure = inGeneric(pricedRows)()
_ = fromClosure.price
--              ^ hover: (field) price: number

-- The caller's constraint may be narrower than the callee's.
---@class DatedPriceRow : PriceRow
---@field date number
---@generic T: DatedPriceRow
---@param tbl Table<T>
local function narrower(tbl)
	_ = firstPriced(tbl).date
	--                   ^ hover: (field) date: number
	_ = firstPriced(tbl).missing
	--                   ^ diag: undefined-field
end
---@generic T
---@param tbl Table<T>
local function unconstrained(tbl)
	_ = firstPriced(tbl).price
	--                   ^ hover: (field) price: number
end
---@generic T: DatedPriceRow
---@param outer Table<T>
local function outerGeneric(outer)
	---@generic T: PriceRow
	---@param inner Table<T>
	local function innerGeneric(inner)
		_ = firstPriced(inner).date
		--                     ^ diag: undefined-field
	end
end

-- ── A value or a container of it ────────────────────────────────────────────

---@generic U
---@param valueOrTable U | Table<U>
---@return U
local function unwrap(valueOrTable) end
_ = unwrap(pricedRows).price
--                     ^ hover: (field) price: number
local unwrappedText = unwrap("text")
--    ^ hover: (local) unwrappedText: string
---@type Map<string, number>
local otherContainer
local unwrappedOther = unwrap(otherContainer)
--    ^ hover: (local) unwrappedOther: Map {\n  Clear: fun(self: Map<K, V>)\n}

-- ── A list as the type argument ──────────────────────────────────

---@generic T
---@param list T[]
---@return Table<T[]>
local function wrapList(list) end
---@generic U
---@param tbl Table<U>
---@return U
local function firstOf(tbl) end
local someList = firstOf(wrapList({}))
--    ^ hover: (local) someList: table
local texts = firstOf(wrapList({ "a" }))
local text = texts[1]
--    ^ hover: (local) text: string
---@generic T
---@param list T[]
local function wrapsOwn(list)
	return firstOf(wrapList(list))
end
local ownText = wrapsOwn({ "a" })[1]
--    ^ hover: (local) ownText: string

-- A row type with a generic method of its own is known.
---@class MethodRow
---@field id number
local MethodRow = {}
---@generic K: keyof MethodRow
---@param key K
---@return MethodRow[K]
function MethodRow:Get(key) end
---@type Table<MethodRow>
local methodRows
_ = firstOf(methodRows).id
--                      ^ hover: (field) id: number
---@type Table<MethodRow[]>
local methodRowLists
_ = firstOf(methodRowLists)[1].id
--                             ^ hover: (field) id: number

-- ── Row types a join already has ────────────────────────────────────────────

---@class JoinQuery<T>
local JoinQuery = {}
---@generic U
---@param rows Table<U>
---@return self<T & U>
function JoinQuery:Join(rows) end
---@type JoinQuery<BagRow & PriceRow>
local joinQuery
_ = joinQuery:Join(pricedRows)
--            ^ hover: (method) function JoinQuery:Join(rows: Table<PriceRow>)\n  -> self<BagRow & PriceRow>
