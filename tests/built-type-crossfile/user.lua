---@diagnostic disable: unused-local
-- The types `defs.lua` builds, named in another file's annotations.

---@param a TopRow
---@param b FunctionRow
---@param c CallbackRow
---@param branch BranchRow
---@param second SecondRow
---@param argument ArgumentRow
---@param entry EntryRow
---@param returned ReturnedRow
---@param aliased AliasedRow
local function positions(a, b, c, branch, second, argument, entry, returned, aliased)
	local v1 = a.name
	--    ^ hover: (local) v1: string
	local v2 = b.name
	--    ^ hover: (local) v2: string
	--           ^ def: external
	local v3 = c.name
	--    ^ hover: (local) v3: string
	--           ^ def: external
	local v4, v5 = branch.retail, branch.classic
	--    ^ hover: (local) v4: string
	--        ^ hover: (local) v5: string
	local v6 = second.name
	--    ^ hover: (local) v6: string
	local v7 = argument.name
	--    ^ hover: (local) v7: string
	local v8 = entry.name
	--    ^ hover: (local) v8: string
	local v9 = returned.name
	--    ^ hover: (local) v9: string
	local v10 = aliased.name
	--    ^ hover: (local) v10: string
	local missing = b.nope
	--                ^ diag: undefined-field
end

---@param d FactoryRow
---@param g GlobalFactoryRow
local function factories(d, g)
	local v1 = d.name
	--    ^ hover: (local) v1: string
	--           ^ def: external
	local v2 = g.name
	--    ^ hover: (local) v2: string
	local missing = d.nope
	--                ^ diag: undefined-field
end

---@param e MappedRow
---@param f MixedRow
local function mapped(e, f)
	local whole = e
	--    ^ hover: (local) whole: MappedRow {\n  num: number\n}
	local v1 = e.num
	--    ^ hover: (local) v1: number
	--           ^ def: external
	local v2 = f.item.id
	--    ^ hover: (local) v2: number
	local v3 = f.maybe
	--    ^ hover: (local) v3: number?
	local v4 = f.later
	--    ^ hover: (local) v4: Gem {
	f.later = nil
	local v5 = f.list
	--    ^ hover: (local) v5: Gem[]
	local v6 = f.named.id
	--    ^ hover: (local) v6: number
	local v7 = f.held.id
	--    ^ hover: (local) v7: number
	local v8 = f.unknown
	--    ^ hover: (local) v8: any
	local missing = e.nope
	--                ^ diag: undefined-field
end

---@param rows Rows<MixedRow>
local function container(rows)
	local name, item, maybe = rows:Get("name", "item", "maybe")
	--    ^ hover: (local) name: string
	--          ^ hover: (local) item: Gem {
	--                ^ hover: (local) maybe: number?
	rows:Get("nope")
	--       ^ diag: generic-constraint-mismatch
end

---@param row OverlaidRow
local function overlaid(row)
	local num, own, extra = row.num, row.own, row.extra
	--    ^ hover: (local) num: number
	--         ^ hover: (local) own: string
	--              ^ hover: (local) extra: boolean
end

---@param row DeferredRow
local function listed(row)
	local whole = row
	--    ^ hover: (local) whole: DeferredRow {\n  later: Gem!,\n  maybe: number?\n}
end

---@param r KeptRow
---@param inner InnerRow
---@param field FieldRow
local function kept(r, inner, field)
	local whole = r
	--    ^ hover: (local) whole: KeptRow {\n  first: string,\n  second: string,\n  third: number,\n  looped: number,\n  last: string\n}
	local v1 = inner
	--    ^ hover: (local) v1: InnerRow {\n  inner: string,\n  innerSecond: string\n}
	local v2 = field
	--    ^ hover: (local) v2: FieldRow {\n  first: string,\n  second: number,\n  third: string\n}
end

---@param row ConflictRow
local function conflict(row)
	local id, same = row.id, row.same
	--    ^ hover: (local) id: string | number
	--        ^ hover: (local) same: string
end

---@param sub SubRow
---@param sub2 SubRow2
local function inherited(sub, sub2)
	local v1, v2, v3 = sub.name, sub.flag, sub2.name
	--    ^ hover: (local) v1: string
	--        ^ hover: (local) v2: boolean
	--            ^ hover: (local) v3: string
end

---@param base BaseRow
---@param child ChildRow
---@param keptChild KeptChildRow
---@param group GroupRow
local function extended(base, child, keptChild, group)
	local v1, v2, v3 = base.base, child.base, child.child
	--    ^ hover: (local) v1: string
	--        ^ hover: (local) v2: string
	--            ^ hover: (local) v3: number
	local missing, missing2 = base.child, keptChild.nope
	--                             ^ diag: undefined-field
	--                                              ^ diag: undefined-field
	local v4, v5 = keptChild.base, keptChild.child
	--    ^ hover: (local) v4: number
	--        ^ hover: (local) v5: string
	local v6, v7 = group.first, group.second
	--    ^ hover: (local) v6: string
	--        ^ hover: (local) v7: string
end

---@param row LibOverlaidRow
local function overlaidElsewhere(row)
	local num, own, extra = row.num, row.own, row.extra
	--    ^ hover: (local) num: number
	--         ^ hover: (local) own: string
	--              ^ hover: (local) extra: boolean
end

---@param text TextRow
---@param toggle ToggleRow
---@param aliased AliasedTextRow
local function sameFunctionName(text, toggle, aliased)
	local v1, v2, v3 = text.text, toggle.on, aliased.text
	--    ^ hover: (local) v1: string
	--        ^ hover: (local) v2: boolean
	--            ^ hover: (local) v3: string
end

-- Fields the scan couldn't follow a chain to, through annotations and through values.
---@param late LateRow
---@param copy CopyRow
---@param dynamic DynamicRow
---@param child SharedChildRow
local function engineOnly(late, copy, dynamic, child)
	local v1, v2 = late.extra, copy.extra
	--    ^ hover: (local) v1: number
	--        ^ hover: (local) v2: Gem {
	local v3, v4 = Built.late.extra, Built.copy.extra
	--    ^ hover: (local) v3: number
	--        ^ hover: (local) v4: Gem {
	local v5, v6 = Built.late.retail, Built.late.classic
	--    ^ hover: (local) v5: string
	--        ^ hover: (local) v6: string
	local missing = late.nope, Built.copy.nope
	--                   ^ diag: undefined-field
	--                                    ^ diag: undefined-field
	-- Names known only at run time, and a base its own file doesn't show.
	local v7, v8 = dynamic.name, dynamic.anything
	--    ^ hover: (local) v7: string
	--        ^ hover: (local) v8: any
	local v9, v10 = child.own, child.shared
	--    ^ hover: (local) v9: string
end

-- No chain builds these.
---@type TimerName
local timer
--^ diag: undefined-doc-name
---@type CacheName
local cache
--^ diag: undefined-doc-name
---@type LabelName
local label
--^ diag: undefined-doc-name
---@type PoolName
local pool
--^ diag: undefined-doc-name
