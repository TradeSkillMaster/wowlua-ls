---@diagnostic disable: unused-local, missing-return, unused-vararg, unused-function
-- Everything declared in the file that uses it.

---@class Query<T>
local Query = {}

---@param name string
---@builds-field 1 string
---@return self<T & built>
function Query:AddString(name) return self end

---@param name string
---@builds-field 1 number
---@return self<T & built>
function Query:AddNumber(name) return self end

-- The method's own row type isn't known to be a `BagRow`, nor not to be.
---@return Query<BagRow>
function Query:AsBags() return self end

---@class ItemRow
---@field item string

---@class BagRow : ItemRow
---@field bags number

---@return Query<ItemRow>
local function newQuery() end

---@param query Query<BagRow>
local function show(query) end

show(newQuery():AddNumber("bags"))
show(newQuery():AddNumber("bags"):AddString("extra"))
show(newQuery())
--   ^ diag: type-mismatch ~missing field: 'bags'
show(newQuery():AddString("bags"))
--   ^ diag: type-mismatch ~wrong type for field: 'bags' (expected `number`, got `string`)
show(newQuery():AddNumber("bagz"))
--   ^ diag: type-mismatch ~missing field: 'bags'

---@return Query<BagRow>
local function good() return newQuery():AddNumber("bags") end
---@return Query<BagRow>
local function missing() return newQuery() end
--                              ^ diag: return-mismatch ~missing field: 'bags'
---@return Query<BagRow>
local function wrongType() return newQuery():AddString("bags") end
--                                ^ diag: return-mismatch ~wrong type for field: 'bags' (expected `number`, got `string`)
---@return Query<BagRow>
local function misspelled() return newQuery():AddNumber("bagz") end
--                                 ^ diag: return-mismatch ~missing field: 'bags'

-- One kept in a field.
local private = {}
---@return Query<BagRow>
local function kept()
    private.query = newQuery():AddNumber("bagz")
    return private.query
    --     ^ diag: return-mismatch ~missing field: 'bags'
end

-- Each value of a call returning several.
---@return boolean, Query<ItemRow>
local function pair() end
---@return boolean, Query<BagRow>
local function forwards() return pair() end
--                               ^ diag: return-mismatch ~missing field: 'bags'

-- A class with many more fields has only some of them named.
---@class ManyFields
---@field a1 number
---@field a2 number
---@field a3 number
---@field a4 number
---@field a5 number
---@field a6 number
---@field a7 number
---@field a8 number
---@field a9 number
---@field b1 number
---@field b2 number
---@field b3 number
---@param query Query<ManyFields>
local function showMany(query) end
showMany(newQuery())
--       ^ diag: type-mismatch ~missing fields: 'a1', 'a2', 'a3', 'a4', 'a5', 'a6', 'a7', 'a8', 'a9', 'b1' and 2 more

-- An alias for a union of strings is what the union written out is.
---@alias (case-insensitive) Side "LEFT"|"RIGHT"
---@alias (opaque) Size 1|2

---@type Query<Side>
local sides
---@type Query<Size>
local sizes

---@param query Query<"LEFT"|"RIGHT">
local function showSides(query) end
---@param query Query<1|2>
local function showSizes(query) end
showSides(sides)
showSizes(sizes)
showSides(sizes)
--        ^ diag: type-mismatch

-- Another member of the declared union may take the value whatever its type args are.
---@type Query<ItemRow>
local items

---@return Query<BagRow>|table
local function bagsOrTable() return items end
---@return Query<BagRow>|any
local function bagsOrAny() return items end
---@return Query<BagRow>|Query
local function bagsOrQuery() return items end
---@return Query<BagRow>|string|Query<BagRow>[]
local function bagsOrList()
    return items
    --     ^ diag: return-mismatch ~missing field: 'bags'
end
---@param query Query<BagRow>|table
local function showOrTable(query) end
showOrTable(items)

-- A subclass is compared by what it gives its parent's type params.
---@class Pair<A, B>
---@class Reversed<A, B> : Pair<B, A>
---@class ReversedAgain<X, Y> : Reversed<X, Y>
---@class Named<X> : Query<string>
---@class Listed<T> : Query<T[]>
---@class Keyed<K, T> : Query<T>
---@class Bare<T> : Query

---@type Reversed<number, string>
local reversed
---@type ReversedAgain<number, string>
local reversedAgain
---@type Named<number>
local named
---@type Listed<string>
local listed
---@type Keyed<string, ItemRow>
local keyed
---@type Bare<number>
local bare

---@return Pair<string, number>
local function swapped() return reversed end
---@return Pair<string, number>
local function swappedAgain() return reversedAgain end
---@return Pair<number, string>
local function notSwapped()
    return reversedAgain
    --     ^ diag: return-mismatch
end
---@return Query<string>
local function strings() return named end
---@return Query<number>
local function notNumbers()
    return named
    --     ^ diag: return-mismatch
end
---@return Query<string[]>
local function lists() return listed end
---@return Query<ItemRow>
local function keyedItems() return keyed end
---@return Query<BagRow>
local function keyedBags()
    return keyed
    --     ^ diag: return-mismatch ~missing field: 'bags'
end
---@return Query<string>
local function bareStrings() return bare end

-- A builder on a row that may be one of several has built onto each of them.
---@class NamedRow
---@field item string
---@field name string

---@type Query<ItemRow?>
local maybe
---@type Query<ItemRow|NamedRow>
local either

---@return Query<BagRow>
local function maybeBags() return maybe:AddNumber("bags") end
---@return Query<BagRow>
local function eitherBags() return either:AddNumber("bags") end
---@return Query<NamedRow>
local function eitherNamed()
    return either:AddNumber("bags")
    --     ^ diag: return-mismatch ~missing field: 'name'
end
show(maybe:AddNumber("bags"))
show(either:AddNumber("bags"))
show(either:AddNumber("bagz"))
--   ^ diag: type-mismatch ~missing field: 'bags'

-- A generic the call binds leaves the type arg open; one the receiver binds is known.
---@generic V
---@param query Query<V|string>
local function showAny(query) end
showAny(items)

---@param other Query<T>
function Query:Join(other) end
items:Join(newQuery():AddNumber("bags"))
newQuery():AddNumber("bags"):Join(items)
--                                ^ diag: type-mismatch ~missing field: 'bags'

-- A call matching an overload isn't held to the first signature's type args.
---@param query Query<BagRow>
---@overload fun(query: Query<ItemRow>, count: number)
local function showSome(query) end
showSome(items, 1)
showSome(items)
--       ^ diag: type-mismatch ~missing field: 'bags'
