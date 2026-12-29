---@diagnostic disable: unused-local
-- `built` inside a `@return` type, from the file calling the builder.

-- ── A class's type argument ─────────────────────────────────────────

local db = RowSchema.New("BAG_ROW"):AddString("itemString"):AddNumber("quantity"):Commit()
--    ^ hover: (local) db: RowTable<BAG_ROW>

local item, qty = db:GetMany("itemString", "quantity")
--    ^ hover: (local) item: string
--          ^ hover: (local) qty: number

db:GetMany("quantty")
--         ^ diag: generic-constraint-mismatch

db:GetMany("")
--          ^ comp: itemString, quantity
-- ^ diag: generic-constraint-mismatch

db:HasField("itemString")
db:HasField("nope")
--          ^ diag: type-mismatch

-- The row's fields aren't the table's.
local notOnTable = db.itemString
--                    ^ diag: undefined-field

-- The schema kept in a local, and committed twice.
local schema = RowSchema.New("KEPT_ROW"):AddString("name")
local kept = schema:Commit()
--    ^ hover: (local) kept: RowTable<KEPT_ROW>
local keptMore = schema:AddNumber("level"):Commit()
local keptName, keptLevel = keptMore:GetMany("name", "level")
--    ^ hover: (local) keptName: string
--              ^ hover: (local) keptLevel: number

---@param row BAG_ROW
local function useRow(row)
    local q = row.quantity
    --    ^ hover: (local) q: number
end

---@param tbl RowTable<BAG_ROW>
local function useTable(tbl)
    local i = tbl:GetMany("itemString")
    --    ^ hover: (local) i: string
end
useTable(db)

-- ── A field of a table, read in functions ───────────────────────────

local private = { db = nil }

function private.Load()
    private.db = RowSchema.New("FIELD_ROW"):AddString("itemString"):AddNumber("slot"):Commit()
end

function private.Read()
    local slot = private.db:GetMany("slot")
    --    ^ hover: (local) slot: number
    local first = private.db:NewQuery():First("itemString")
    --    ^ hover: (local) first: string
    return slot, first
end

-- ── Other types around it ───────────────────────────────────────────

local rowSchema = RowSchema.New("LIST_ROW"):AddString("name"):AddNumber("count")

local rows = rowSchema:ReadAll()
--    ^ hover: (local) rows: LIST_ROW[]
local rowName = rows[1].name
--    ^ hover: (local) rowName: string

local byName = rowSchema:ReadByName()
--    ^ hover: (local) byName: table<string, LIST_ROW>
local byNameCount = byName["x"].count
--    ^ hover: (local) byNameCount: number

local maybe = rowSchema:ReadFirst()
--    ^ hover: (local) maybe: LIST_ROW?

for i, row in rowSchema:Iterate() do
    --  ^ hover: (local) row: LIST_ROW {
    local n = row.name
    --    ^ hover: (local) n: string
end

local tbl, list = rowSchema:CommitWithRows()
--    ^ hover: (local) tbl: RowTable<LIST_ROW>
--         ^ hover: (local) list: LIST_ROW[]

-- `built` alone still gives the built type itself.
local newRow = rowSchema:NewRow()
--    ^ hover: (local) newRow: LIST_ROW {

-- ── Extended schemas ────────────────────────────────────────────────

local child = rowSchema:Extend("CHILD_ROW"):AddString("extra"):Commit()
--    ^ hover: (local) child: RowTable<CHILD_ROW>
local childExtra, childCount = child:GetMany("extra", "count")
--    ^ hover: (local) childExtra: string
--                ^ hover: (local) childCount: number
child:GetMany("missing")
--            ^ diag: generic-constraint-mismatch

-- ── No name, and nothing built ──────────────────────────────────────

local plain = PlainSchema:AddString("key"):Commit()
--    ^ hover: (local) plain: RowTable<{key: string}>
local plainKey = plain:GetMany("key")
--    ^ hover: (local) plainKey: string
plain:GetMany("other")
--            ^ diag: generic-constraint-mismatch

local empty = PlainSchema:Commit()
--    ^ hover: (local) empty: RowTable<table>
local emptyField = empty:GetMany("anything")
--    ^ hover: (local) emptyField: any

-- ── `self<T & built>`: adding to a row type ─────────────────────────

---@type RowQuery<SHARED_ROW>
local query

local withTotal = query:WithField("total", "number")
--    ^ hover: (local) withTotal: RowQuery<SHARED_ROW & {total: number}>
local label, total = withTotal:First("label", "total")
--    ^ hover: (local) label: string
--           ^ hover: (local) total: number
withTotal:First("totl")
--              ^ diag: generic-constraint-mismatch
withTotal:First("")
--               ^ comp: amount, label, total
-- ^ diag: generic-constraint-mismatch

-- The query it was called on is as it was.
query:First("total")
--          ^ diag: generic-constraint-mismatch

local both = withTotal:WithField("flag", "boolean")
--    ^ hover: (local) both: RowQuery<SHARED_ROW & {flag: boolean, total: number}>
local bLabel, bTotal, bFlag = both:First("label", "total", "flag")
--    ^ hover: (local) bLabel: string
--            ^ hover: (local) bTotal: number
--                    ^ hover: (local) bFlag: boolean

-- Two queries from one.
local other = withTotal:WithField("note", "string")
--    ^ hover: (local) other: RowQuery<SHARED_ROW & {note: string, total: number}>
other:First("flag")
--          ^ diag: generic-constraint-mismatch

-- The last type given for a name counts.
local again = withTotal:WithField("total", "string"):First("total")
--    ^ hover: (local) again: string

-- Through a method returning `self`, and a parameter `keyof T`.
local ordered = query:WithField("total", "number"):OrderBy("total"):WithField("flag", "boolean"):OrderBy("label")
local oTotal, oFlag, oAmount = ordered:First("total", "flag", "amount")
--    ^ hover: (local) oTotal: number
--            ^ hover: (local) oFlag: boolean
--                   ^ hover: (local) oAmount: number
ordered:OrderBy("nope")
--              ^ diag: type-mismatch

-- From a schema's table to a query.
local fromDb = db:NewQuery():WithField("total", "number")
--    ^ hover: (local) fromDb: RowQuery<BAG_ROW & {total: number}>
local fItem, fTotal = fromDb:First("itemString", "total")
--    ^ hover: (local) fItem: string
--           ^ hover: (local) fTotal: number

-- A query whose row type isn't known: only its added fields are.
---@type RowQuery
local unknown
local uTotal, uOther = unknown:WithField("total", "number"):First("total", "other")
--    ^ hover: (local) uTotal: number
--            ^ hover: (local) uOther: any

-- A field whose name isn't written out.
---@param name string
local function dynamic(name)
    local dyn = query:WithField(name, "number")
    local dLabel = dyn:First("label")
    --    ^ hover: (local) dLabel: string
    dyn:First("whatever")
end

-- ── A class's own field, and a builder that may be nil ──────────────

---@class RowHolder
local RowHolder = {}

function RowHolder:Load()
    self._db = RowSchema.New("HOLDER_ROW"):AddString("name"):Commit()
    self._query = self._db:NewQuery():WithField("total", "number")
end

function RowHolder:Read()
    local name = self._db:GetMany("name")
    --    ^ hover: (local) name: string
    local qTotal, qName = self._query:First("total", "name")
    --    ^ hover: (local) qTotal: number
    --              ^ hover: (local) qName: string
    return name, qTotal, qName
end

---@type RowQuery<SHARED_ROW>?
local maybeQuery
---@diagnostic disable-next-line: need-check-nil
local maybeTotal, maybeLabel = maybeQuery:WithField("total", "number"):First("total", "label")
--    ^ hover: (local) maybeTotal: number
--                ^ hover: (local) maybeLabel: string

-- The method's own hover shows what the call built; the key strings name the fields.
schema:Commit()
--     ^ hover: (method) function RowSchema:Commit()\n  -> RowTable<KEPT_ROW>
withTotal:OrderBy("total")
--                 ^ hover: (field) total: number
withTotal:OrderBy("label")
--                 ^ hover: (field) label: string  def: external

-- `built` first in a type, with spaces around the operator.
local withExtras = schema:NewRowWithExtras()
local extrasName, extrasNote = withExtras.name, withExtras.note
--    ^ hover: (local) extrasName: string
--                ^ hover: (local) extrasNote: string
local found = schema:FindRow()
--    ^ hover: (local) found: KEPT_ROW?

-- As a later return.
local committed, later = schema:TryCommit()
--               ^ hover: (local) later: RowTable<KEPT_ROW>
local laterName = later:GetMany("name")
--    ^ hover: (local) laterName: string
later:GetMany("nope")
--            ^ diag: generic-constraint-mismatch

-- ── A builder that differs by branch ────────────────────────────────

---@param cond boolean
local function byBranch(cond)
    local s = RowSchema.New("BRANCH_ROW"):AddString("a")
    if cond then
        s = s:AddString("b"):AddString("kind")
    else
        s = s:AddNumber("c"):AddNumber("kind")
    end
    local branched = s:AddString("d"):Commit()
    local a, b, c, d, kind = branched:GetMany("a", "b", "c", "d", "kind")
    --    ^ hover: (local) a: string
    --       ^ hover: (local) b: string
    --          ^ hover: (local) c: number
    --             ^ hover: (local) d: string
    --                ^ hover: (local) kind: number | string
    branched:GetMany("e")
    --               ^ diag: generic-constraint-mismatch
    local row = s:NewRow()
    return row.b, row.c
end

---@param cond boolean
local function addedByBranch(cond)
    local s = RowSchema.New("OPTIONAL_ROW"):AddString("a")
    if cond then
        s = s:AddNumber("b")
    end
    local a, b = s:Commit():GetMany("a", "b")
    --    ^ hover: (local) a: string
    --       ^ hover: (local) b: number
end

---@param cond boolean
local function pickedByOr(cond)
    local base = RowSchema.New("PICKED_ROW"):AddString("a")
    local s = cond and base:AddString("b") or base:AddNumber("c")
    local b, c = s:Commit():GetMany("b", "c")
    --    ^ hover: (local) b: string
    --       ^ hover: (local) c: number
end

-- ── A builder that may come with fields: any key goes ───────────────

---@param s RowSchema
---@return RowSchema
local function addCommon(s)
    local partly = s:AddString("common"):Commit()
    --    ^ hover: (local) partly: RowTable<{common: string} & table>
    local common, unlisted = partly:GetMany("common", "unlisted")
    --    ^ hover: (local) common: string
    --            ^ hover: (local) unlisted: any
    return s
end

local helped = addCommon(RowSchema.New("HELPED_ROW"):AddString("first")):AddNumber("last"):Commit()
local hFirst, hCommon, hLast = helped:GetMany("first", "common", "last")
--    ^ hover: (local) hFirst: any
--                     ^ hover: (local) hLast: number

local holder = {}
---@type RowSchema
holder.schema = nil
holder.schema:AddString("name"):Commit():GetMany("other")

-- ── A field typed by an argument with no type ───────────────────────

local functions = {}
local defaults = RowSchema.New("DEFAULT_ROW"):AddDefault("known", 5):AddDefault("late", functions.get()):Commit()
local dKnown, dLate = defaults:GetMany("known", "late")
--    ^ hover: (local) dKnown: number
--            ^ hover: (local) dLate: any
function functions.get() return 5 end

-- The entry point returns `self`, on a class kept in the addon's namespace.
local _, ns = ...
local made = ns.RowMaker.Create("MADE_ROW"):Add("name"):Commit()
--    ^ hover: (local) made: RowTable<MADE_ROW>
made:GetMany("nope")
--           ^ diag: generic-constraint-mismatch

-- ── A field whose name isn't written out, after some that are ───────

local COLUMN = "cost"
local loose = RowSchema.New("LOOSE_ROW"):AddString("name"):AddNumber(COLUMN):AddString("last"):Commit()
local lName, lCost, lLast = loose:GetMany("name", "cost", "last")
--    ^ hover: (local) lName: string
--                  ^ hover: (local) lLast: string
local looseQuery = query:WithField("total", "number"):WithField(COLUMN, "number")
local lqLabel, lqTotal, lqCost = looseQuery:First("label", "total", "cost")
--    ^ hover: (local) lqLabel: string
--             ^ hover: (local) lqTotal: number

local numbered = RowSchema.New("NUMBERED_ROW"):AddString("name")
for i = 1, 3 do
    numbered = numbered:AddNumber("n" .. i)
end
local nName, nOne = numbered:Commit():GetMany("name", "n1")
--    ^ hover: (local) nName: string
-- The schema it was called on is as it was.
schema:AddNumber(COLUMN)
schema:Commit():GetMany("cost")
--                      ^ diag: generic-constraint-mismatch
PlainSchema:AddString(COLUMN):AddString("key"):Commit():GetMany("cost")

-- ── Types another file's functions build, without a `@return` ───────

local withExtra = QueryWithExtra()
--    ^ hover: (local) withExtra: RowQuery<SHARED_ROW & { extra: string }>
local weExtra, weAmount = withExtra:First("extra", "amount")
--    ^ hover: (local) weExtra: string
--             ^ hover: (local) weAmount: number
withExtra:First("typo")
--              ^ diag: generic-constraint-mismatch
withExtra:First("")
--               ^ comp: amount, extra, label
-- ^ diag: generic-constraint-mismatch
withExtra:OrderBy("extra")
--                 ^ hover: (field) extra: string
withExtra:OrderBy("label")
--                 ^ hover: (field) label: string  def: external
withExtra:OrderBy("typo")
--                ^ diag: type-mismatch
QueryWithTwoExtras():First("extra", "second", "label", "typo")
--                                                     ^ diag: generic-constraint-mismatch
-- Added to here.
withExtra:WithField("more", "number"):First("extra", "more", "label", "typo")
--                                                                    ^ diag: generic-constraint-mismatch
-- A name not written out: any key goes.
QueryWithNamed("x"):First("known", "whatever")

-- A row type that is a generic class.
BoxQueryWithExtra():First("extra", "content", "typo")
--                                            ^ diag: generic-constraint-mismatch

-- A value another file built may have any key.
ReadKey(MakeRecord("x"), "x")
ReadKey(MakeObject(), "Inherited")
ReadKey(MakeMixedList(), "name")
QueryOfRecord():First("width", "x")
QueryOfRecord():WithField("extra", "string"):First("extra", "x")

---@param cond boolean
---@param name string
local function writesToValues(cond, name)
    local record = MakeRecord("x")
    record.added = 1
    record.sub.nested = 1
    ReadKey(record, "added")
    ReadKey(record.sub, "nested")
    local filled = MakeRecord("x")
    filled[name] = 1
    ReadKey(filled, "anything")
    local either = cond and MakeRecord("x")
    if either then
        either.guarded = 1
        ReadKey(either, "guarded")
    end
    -- Rows of a type a builder built are values too.
    local builtRows = ReadBuiltRows()
    for i = 1, #builtRows do
        local row = builtRows[i]
        row.computed = row.key .. "!"
    end
    SortRows(builtRows, "computed")
    local builtRow = FindBuiltRow()
    if builtRow then
        builtRow.label = "a"
        ReadKey(builtRow, "label")
    end
end
