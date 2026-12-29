---@diagnostic disable: unused-local, missing-return, unused-vararg, unused-function
-- A class or record given as a type argument is compared by its fields.

---@param query TafQuery<TafBagRow>
local function show(query) end

-- ── Parameters ──────────────────────────────────────────────────────

show(TafNewQuery():AddNumber("bags"))
show(TafNewQuery():AddNumber("bags"):AddString("extra"))
show(TafNewQuery():AddString("extra"):AddNumber("bags"):OrderBy("bags"))
show(TafNewQuery())
--   ^ diag: type-mismatch ~got `TafQuery<TafItem>`; missing field: 'bags'
show(TafNewQuery():AddString("bags"))
--   ^ diag: type-mismatch ~wrong type for field: 'bags' (expected `number`, got `string`)
show(TafNewQuery():AddNumber("bagz"))
--   ^ diag: type-mismatch ~missing field: 'bags'
-- A function of another file.
TafShow(TafNewQuery():AddNumber("bags"))
TafShow(TafNewQuery():AddNumber("bagz"))
--      ^ diag: type-mismatch ~missing field: 'bags'

-- ── Returns ─────────────────────────────────────────────────────────

---@return TafQuery<TafBagRow>
local function good() return TafNewQuery():AddNumber("bags") end
---@return TafQuery<TafBagRow>
local function more() return TafNewQuery():AddNumber("bags"):AddString("extra") end
---@return TafQuery<TafBagRow>
local function missing() return TafNewQuery() end
--                              ^ diag: return-mismatch ~got `TafQuery<TafItem>`; missing field: 'bags'
---@return TafQuery<TafBagRow>
local function wrongType() return TafNewQuery():AddString("bags") end
--                                ^ diag: return-mismatch ~wrong type for field: 'bags' (expected `number`, got `string`)
---@return TafQuery<TafBagRow>
local function misspelled() return TafNewQuery():AddNumber("bagz") end
--                                 ^ diag: return-mismatch ~missing field: 'bags'

-- Any of several returns, a later value, and an optional one.
---@param cond boolean
---@return boolean
---@return TafQuery<TafBagRow>?
local function several(cond)
    if cond then
        return true, TafNewQuery()
        --           ^ diag: return-mismatch ~missing field: 'bags'
    elseif TafView then
        return true, TafNewQuery():AddNumber("bags")
    end
    return false, nil
end

-- ── Where the value comes from ──────────────────────────────────────

local stored = TafNewQuery():AddNumber("bagz")
show(stored)
--   ^ diag: type-mismatch ~missing field: 'bags'
---@return TafQuery<TafBagRow>
local function fromLocal() return stored end
--                                ^ diag: return-mismatch ~missing field: 'bags'

---@param query TafQuery<TafItem>
---@return TafQuery<TafBagRow>
local function fromParam(query) return query end
--                                     ^ diag: return-mismatch ~missing field: 'bags'

-- Fields another file writes.
show(TafView.good)
show(TafView.bad)
--   ^ diag: type-mismatch ~missing field: 'bags'
show(TafView.wrong)
--   ^ diag: type-mismatch ~wrong type for field: 'bags'
---@return TafQuery<TafBagRow>
local function fromGoodField() return TafView.good end
---@return TafQuery<TafBagRow>
local function fromBadField() return TafView.bad end
--                                   ^ diag: return-mismatch ~missing field: 'bags'

---@class TafHolder
---@field items TafQuery<TafItem>
---@field bags TafQuery<TafBagRow>
---@field maybe TafQuery<TafItem>?
local Holder = {}
---@return TafQuery<TafBagRow>
function Holder:Bags() return self.bags end
---@return TafQuery<TafBagRow>
function Holder:Items() return self.items end
--                             ^ diag: return-mismatch ~missing field: 'bags'
---@return TafQuery<TafBagRow>?
function Holder:Maybe() return self.maybe end
--                             ^ diag: return-mismatch ~missing field: 'bags'

---@type TafQuery<TafItem>[]
local list = {}
show(list[1])
--   ^ diag: type-mismatch ~missing field: 'bags'
---@return TafQuery<TafBagRow>
local function fromList() return list[1] end
--                               ^ diag: return-mismatch ~missing field: 'bags'

-- ── The row types ───────────────────────────────────────────────────

-- Unrelated classes with the same fields; more fields are fine.
---@class TafSame
---@field item string
---@field bags number
---@field other boolean
---@type TafQuery<TafSame>
local same
show(same)

-- Several fields off are all named.
---@class TafOther
---@field bags string
---@type TafQuery<TafOther>
local other
show(other)
--   ^ diag: type-mismatch ~missing field: 'item'; wrong type for field: 'bags' (expected `number`, got `string`)

-- An optional field may be left out, and isn't enough for a required one.
---@class TafOptional
---@field item string
---@field bags? number
---@type TafQuery<TafOptional>
local optional
show(optional)
--   ^ diag: type-mismatch ~wrong type for field: 'bags' (expected `number`, got `number?`)
---@param query TafQuery<TafOptional>
local function showOptional(query) end
showOptional(TafNewQuery())
showOptional(TafNewQuery():AddString("bags"))
--           ^ diag: type-mismatch ~wrong type for field: 'bags'

-- A field added over one of another type.
---@type TafQuery<TafBagRow>
local bagQuery
show(bagQuery:AddNumber("bags"))
show(bagQuery:AddString("bags"))
--   ^ diag: type-mismatch ~wrong type for field: 'bags'

-- Records and intersections, declared or passed.
---@param query TafQuery<{bags: number}>
local function showRecord(query) end
showRecord(TafNewQuery():AddNumber("bags"))
showRecord(bagQuery)
showRecord(TafNewQuery())
--         ^ diag: type-mismatch ~missing field: 'bags'
---@param query TafQuery<TafItem & {bags: number}>
local function showJoined(query) end
showJoined(bagQuery)
showJoined(TafNewQuery():AddNumber("bags"))
showJoined(TafNewQuery())
--         ^ diag: type-mismatch ~missing field: 'bags'
---@return TafQuery<{bags: number}>
local function returnsRecord() return TafNewQuery() end
--                                    ^ diag: return-mismatch ~missing field: 'bags'

-- One of several.
---@param query TafQuery<TafOther>|TafQuery<TafBagRow>
local function showEither(query) end
showEither(bagQuery)
showEither(other)
showEither(TafNewQuery())
--         ^ diag: type-mismatch ~missing field: 'bags'
---@param query TafQuery<TafOther | TafBagRow>
local function showUnion(query) end
showUnion(bagQuery)
showUnion(TafNewQuery():AddNumber("bags"))
showUnion(TafNewQuery())
--        ^ diag: type-mismatch ~missing field: 'bags'
---@param query TafQuery<TafBagRow?>
local function showMaybeRow(query) end
showMaybeRow(TafNewQuery():AddNumber("bags"))
showMaybeRow(TafNewQuery())
--           ^ diag: type-mismatch ~missing field: 'bags'

-- A row is no plain value.
---@type TafQuery<string>
local texts
show(texts)
--   ^ diag: type-mismatch ~got `TafQuery<string>`

-- ── Row types that aren't known ─────────────────────────────────────

---@type TafQuery
local untyped
show(untyped)
show(untyped:AddNumber("other"))
show(untyped:AddString("bags"))
---@type TafQuery<any>
local anyRows
show(anyRows)
---@type TafQuery<table>
local tables
show(tables)
---@type TafQuery<table<string, number>>
local maps
show(maps)
---@param name string
local function dynamic(name)
    show(TafNewQuery():AddNumber(name))
end

---@generic T
---@param query TafQuery<T>
---@return TafQuery<T>
local function same2(query)
    show(query)
    return query
end
---@generic T
---@param query TafQuery<T>
---@return TafQuery<TafBagRow>
local function claimsBags(query) return query end
show(same2(bagQuery))
show(same2(TafNewQuery()))
--   ^ diag: type-mismatch ~missing field: 'bags'

-- ── A class made from another ───────────────────────────────────────

---@class TafSorted<T> : TafQuery<T>
---@type TafSorted<TafSame>
local sorted
show(sorted)
---@type TafSorted<TafItem>
local sortedItems
show(sortedItems)
--   ^ diag: type-mismatch ~expected `TafQuery<TafBagRow>` for parameter 'query', got `TafSorted<TafItem>`

-- Methods are fields too, found on the class or its parents.
---@class TafWidget
---@field name string
local Widget = {}
function Widget:Draw() end
---@class TafButton : TafWidget
local Button = {}
function Button:Click() end
---@param pool TafQuery<TafButton>
local function buttons(pool) end
---@type TafQuery<TafWidget>
local widgets
buttons(widgets)
--      ^ diag: type-mismatch ~missing field: 'Click'

-- A field holding a class takes that class or one made from it, as anywhere else.
---@class TafDrawn
---@field widget TafWidget
---@class TafClicked
---@field widget TafButton
---@class TafLabeled
---@field widget TafSame
---@param query TafQuery<TafDrawn>
local function draw(query) end
---@type TafQuery<TafClicked>
local clicked
draw(clicked)
---@type TafQuery<TafLabeled>
local labeled
draw(labeled)
--   ^ diag: type-mismatch ~wrong type for field: 'widget' (expected `TafWidget`, got `TafSame`)
