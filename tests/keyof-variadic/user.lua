---@diagnostic disable: unused-local, empty-block

---@type KvQuery<KvRow>
local q

-- Each key gives its field's type, in order; past them there is nothing.
local quantity, item, note, extra = q:GetMany("quantity", "itemString", "note")
--    ^ hover: (local) quantity: number
local _ = item
--        ^ hover: (local) item: string
_ = note
--  ^ hover: (local) note: string?
_ = extra
--  ^ hover: (local) extra: nil

-- After a fixed parameter and a fixed return.
local count, first, second = q:GetLimited(5, "tags", "quantity")
--    ^ hover: (local) count: number
_ = first
--  ^ hover: (local) first: string[]
_ = second
--  ^ hover: (local) second: number

-- In a returned function, directly or as a class's type argument.
for i, x, y in q:Iterator("quantity", "itemString") do
	_ = i
	--  ^ hover: (local) i: number
	_ = x
	--  ^ hover: (local) x: number
	_ = y
	--  ^ hover: (local) y: string
end
local iterator = q:Iterator("quantity", "itemString")
--    ^ hover: (local) function iterator()\n  -> number, number, string
for _, x, y in q:ObjectIterator("quantity", "itemString"):Reverse() do
	_ = x
	--  ^ hover: (local) x: number
	_ = y
	--  ^ hover: (local) y: string
end

-- A generic function's own `T`.
---@type KvRow
local row
local picked, pickedTags = KvPick(row, "itemString", "tags")
--    ^ hover: (local) picked: string
_ = pickedTags
--  ^ hover: (local) pickedTags: string[]

-- Through an unannotated function.
local firstItem, firstQuantity = KvFirst(q)
--    ^ hover: (local) firstItem: string
_ = firstQuantity
--  ^ hover: (local) firstQuantity: number

-- `T[K] ...`
local t1, t2 = q:Trailing("quantity", "itemString")
--    ^ hover: (local) t1: number
_ = t2
--  ^ hover: (local) t2: string
local _, l1, l2 = q:TrailingInList("quantity", "itemString")
_ = l1
--  ^ hover: (local) l1: number
_ = l2
--  ^ hover: (local) l2: string
for _, x, y in q:TrailingInFunction("quantity", "itemString") do
	_ = x
	--  ^ hover: (local) x: number
	_ = y
	--  ^ hover: (local) y: string
end

-- A key that is no field is reported at any position, and leaves the others typed.
local bad, good = q:GetMany("bogus", "quantity")
--                          ^ diag: generic-constraint-mismatch
_ = bad
--  ^ hover: (local) bad: any
_ = good
--  ^ hover: (local) good: number
q:Iterator("quantity", "itemString", "bogus")
--                                    ^ diag: generic-constraint-mismatch
KvPick(row, "quantity", "bogus")
--                       ^ diag: generic-constraint-mismatch

-- Field names complete at every position.
q:GetMany("")
--         ^ comp: itemString, note, quantity, tags  diag: generic-constraint-mismatch
q:GetMany("quantity", "note", "")
--                             ^ comp: itemString, note, quantity, tags  diag: generic-constraint-mismatch
q:GetLimited(5, "quantity", "")
--                           ^ comp: itemString, note, quantity, tags  diag: generic-constraint-mismatch
KvPick(row, "quantity", "")
--                       ^ comp: itemString, note, quantity, tags  diag: generic-constraint-mismatch

-- An unannotated function passing on a tuple-union's cases.
local ok, tried, triedItem = KvTryBoth(q)
if ok then
	_ = tried
	--  ^ hover: (local) tried: number
	_ = triedItem
	--  ^ hover: (local) triedItem: string
end

local items, quantities = q:GetLists("itemString", "quantity")
--    ^ hover: (local) items: string[]
_ = quantities
--  ^ hover: (local) quantities: number[]

local forwarded, forwardedItem = KvForward(q, "itemString")
--    ^ hover: (local) forwarded: number
_ = forwardedItem
--  ^ hover: (local) forwardedItem: any

-- Fields only another file's code writes read as `KvHolder.size` does, which nothing
-- here has read before.
local size, label, list = KvPick(KvHolder, "size", "label", "list")
--    ^ hover: (local) size: number
_ = label
--  ^ hover: (local) label: string
_ = list
--  ^ hover: (local) list: string[]
local width, title = KvPick(KvMakeOptions(), "width", "title")
--    ^ hover: (local) width: number
_ = title
--  ^ hover: (local) title: string
