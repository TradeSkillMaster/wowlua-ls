---@diagnostic disable: unused-local, missing-return, unused-function

---@type GcaTable<GcaPriceRow>
local prices
---@type GcaTable<GcaVendorRow>
local vendors

-- ── A generic in a class's type argument binds to the argument's ────────────

local row = GcaFirst(prices)
--    ^ hover: (local) row: GcaPriceRow {\n  itemString: string,\n  price: number\n}
local rowPrice = GcaFirst(prices).price
--    ^ hover: (local) rowPrice: number

---@type GcaMap<string, number>
local map
local value = GcaAnyValue(map)
--    ^ hover: (local) value: number

---@generic K, V
---@param m GcaMap<K, V>
---@return V, K
local function swap(m) end
local swappedValue, swappedKey = swap(map)
--    ^ hover: (local) swappedValue: number
_ = swappedKey
--  ^ hover: (local) swappedKey: string

---@type GcaDict<string, boolean>
local dict
---@generic K, V
---@param d GcaDict<K, V>
---@return V, K
local function dictSwap(d) end
local dictValue, dictKey = dictSwap(dict)
--    ^ hover: (local) dictValue: boolean
_ = dictKey
--  ^ hover: (local) dictKey: string

-- From a field, optional or not, and from another call.
local fromField = GcaFirst(GcaHolder.prices).price
--    ^ hover: (local) fromField: number
if GcaHolder.maybe then
	local guarded = GcaFirst(GcaHolder.maybe).price
	--    ^ hover: (local) guarded: number
end
---@generic R
---@param sample R
---@return GcaTable<R>
local function tableOf(sample) end
local fromCall = GcaFirst(tableOf(5))
--    ^ hover: (local) fromCall: number

-- Through an optional parameter, a union and an alias.
---@generic U
---@param tbl? GcaTable<U>
---@return U
local function firstOptional(tbl) end
local optional = firstOptional(prices).price
--    ^ hover: (local) optional: number
---@generic U
---@param tbl string|GcaTable<U>
---@return U
local function firstNamed(tbl) end
local named = firstNamed(prices).price
--    ^ hover: (local) named: number
---@generic U
---@param tbl GcaRows<U>
---@return U
local function firstAlias(tbl) end
local aliased = firstAlias(prices).price
--    ^ hover: (local) aliased: number

-- ── Classes inheriting the parameter's class ────────────────────────────────

---@type GcaPriceTable
local priceTable
local inherited = GcaFirst(priceTable).price
--    ^ hover: (local) inherited: number
---@type GcaSubPriceTable
local subPriceTable
local inheritedTwice = GcaFirst(subPriceTable).price
--    ^ hover: (local) inheritedTwice: number
---@type GcaSwapped<string, number>
local swapped
local reordered = GcaAnyValue(swapped)
--    ^ hover: (local) reordered: string
---@type GcaPriceTable & {extra: boolean}
local mixed
local fromIntersection = GcaFirst(mixed).price
--    ^ hover: (local) fromIntersection: number

-- ── A generic inside the type argument ──────────────────────────────────────

---@type GcaTable<number[]>
local lists
---@generic U
---@param tbl GcaTable<U[]>
---@return U
local function firstElement(tbl) end
local element = firstElement(lists)
--    ^ hover: (local) element: number
---@type GcaTable<table<string, boolean>>
local maps
---@generic K, V
---@param tbl GcaTable<table<K, V>>
---@return V, K
local function firstEntry(tbl) end
local entryValue, entryKey = firstEntry(maps)
--    ^ hover: (local) entryValue: boolean
_ = entryKey
--  ^ hover: (local) entryKey: string
---@type GcaTable<number?>
local optionals
---@generic U
---@param tbl GcaTable<U?>
---@return U
local function firstPresent(tbl) end
local present = firstPresent(optionals)
--    ^ hover: (local) present: number

-- ── What the binding reaches ────────────────────────────────────────────────

---@generic U
---@param tbl GcaTable<U>
---@param callback fun(row: U)
local function each(tbl, callback) end
each(prices, function(priceRow)
	_ = priceRow.price
	--           ^ hover: (field) price: number
end)

---@generic U
---@param tbl GcaTable<U>
---@param item U
local function insert(tbl, item) end
---@type GcaTable<number>
local numbers
insert(numbers, 5)
insert(numbers, "five")
--              ^ diag: type-mismatch

---@generic U: GcaPriceRow
---@param tbl GcaTable<U>
---@return U
local function firstPriced(tbl) end
_ = firstPriced(prices)
_ = firstPriced(vendors)
--              ^ diag: generic-constraint-mismatch

-- A generic function passing on its own parameter, also of the same name.
---@generic T
---@param tbl GcaTable<T>
---@return T
local function wrap(tbl)
	local inner = GcaFirst(tbl)
	--    ^ hover: (local) inner: T
	local again = tableOf(inner)
	--    ^ hover: (local) again: GcaTable<T>
	return inner
end
local wrapped = wrap(prices).price
--    ^ hover: (local) wrapped: number
---@generic U
---@param tbl GcaTable<U>
---@return U
local function wrapSame(tbl)
	local inner = GcaFirst(tbl)
	--    ^ hover: (local) inner: U
	return inner
end
local wrappedSame = wrapSame(prices).price
--    ^ hover: (local) wrappedSame: number

-- ── Arguments that say nothing about it ─────────────────────────────────────

---@type GcaTable
local untyped
local unknown = GcaFirst(untyped)
--    ^ hover: (local) unknown: ?
---@type GcaMap
local untypedMap
local unknownValue = GcaAnyValue(untypedMap)
--    ^ hover: (local) unknownValue: ?
---@generic T
---@return GcaTable<T>
local function make() end
local unbound = GcaFirst(make())
--    ^ hover: (local) unbound: any

-- ── Joining row types ───────────────────────────────────────────────────────

---@type GcaQuery<GcaBagRow>
local query

local joined = query:InnerJoin(prices, "itemString")
--    ^ hover: (local) joined: GcaQuery<GcaBagRow & GcaPriceRow>
_ = query:InnerJoin(prices, "itemString")
--        ^ hover: (method) function GcaQuery:InnerJoin(other: GcaTable<GcaPriceRow>, field: string)\n  -> self<GcaBagRow & GcaPriceRow>
local qty, price = joined:GetFirstResult("quantity", "price")
--    ^ hover: (local) qty: number
_ = price
--  ^ hover: (local) price: number
_ = joined:GetFirstResult("itemString")
_ = joined:GetFirstResult("prce")
--                         ^ diag: generic-constraint-mismatch
_ = joined:GetFirstResult("price", "vendor")
--                                  ^ diag: generic-constraint-mismatch
_ = joined:GetFirstResult("")
--                         ^ comp: itemString, price, quantity  diag: generic-constraint-mismatch

local joinedTwice = joined:InnerJoin(vendors, "vendor"):InnerJoin(prices, "itemString")
--    ^ hover: (local) joinedTwice: GcaQuery<GcaBagRow & GcaPriceRow & GcaVendorRow>
local vendor, vendorPrice = joinedTwice:GetFirstResult("vendor", "price")
--    ^ hover: (local) vendor: string
_ = vendorPrice
--  ^ hover: (local) vendorPrice: number
_ = joinedTwice:GetFirstResult("missing")
--                              ^ diag: generic-constraint-mismatch

-- A row type that isn't known may have any field.
local joinedUnknown = query:InnerJoin(untyped, "itemString")
_ = joinedUnknown:GetFirstResult("quantity")
---@type GcaTable<any>
local anyRows
local joinedAny = query:InnerJoin(anyRows, "itemString")
_ = joinedAny:GetFirstResult("quantity", "whatever")

-- A joined row type is one like any other.
---@type GcaTable<GcaBagRow & GcaPriceRow>
local bagPrices
local bagPrice = GcaFirst(bagPrices).price
--    ^ hover: (local) bagPrice: number
---@type GcaQuery<GcaVendorRow>
local vendorQuery
_ = vendorQuery:InnerJoin(bagPrices, "itemString")
--              ^ hover: (method) function GcaQuery:InnerJoin(\n  other: GcaTable<GcaBagRow & GcaPriceRow>,\n  field: string\n)\n  -> self<GcaVendorRow & GcaBagRow & GcaPriceRow>

-- ── keyof an intersection as a parameter's type ─────────────────────────────

---@class GcaLeft
local Left = {}
function Left:OnLeft() end
---@class GcaRight
local Right = {}
function Right:OnRight() end

---@generic T
---@param target T
---@param handler keyof T
local function register(target, handler) end
---@type GcaLeft & GcaRight
local both
register(both, "OnLeft")
--              ^ def: local 243:10
register(both, "OnRight")
--              ^ def: local 246:10  hover: (method) function GcaRight:OnRight()  comp: OnLeft, OnRight
register(both, "OnNeither")
--              ^ diag: type-mismatch
both:OnRight()
--   ^ refs: 246:16, 256:17, 260:6

---@type GcaLeft & any
local open
register(open, "OnNeither")

-- ── A table whose type a later statement gives ──────────────────────────────

local private = {}
function private.Read()
	local later = GcaFirst(private.prices)
	--    ^ hover: (local) later: GcaPriceRow {\n  itemString: string,\n  price: number\n}
	local laterJoin = query:InnerJoin(private.prices, "itemString")
	--    ^ hover: (local) laterJoin: GcaQuery<GcaBagRow & GcaPriceRow>
	return later, laterJoin
end
function private.Load()
	private.prices = tableOf(row)
end

-- ── A class another file declares, opened again here ────────────────────────

---@class GcaReopened
local Reopened = GcaReopened
function Reopened:Read()
	_ = GcaFirst(self).price
	--                 ^ hover: (field) price: number
	_ = self.newest.price
	--              ^ hover: (field) price: number
end
_ = GcaFirst(Reopened).missing
--                     ^ diag: undefined-field
