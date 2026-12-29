---@diagnostic disable: create-global, unused-local, unused-vararg, missing-return
-- `built` inside a `@return` type: a builder whose calls return a container of the
-- type it builds, used here and from `user.lua`.

---@class RowTable<T>
RowTable = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function RowTable:GetMany(...) end

---@param key keyof T
---@return boolean
function RowTable:HasField(key) end

---@return RowQuery<T>
function RowTable:NewQuery() end

---@class RowQuery<T>
RowQuery = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function RowQuery:First(...) end

---@param key keyof T
---@return self
function RowQuery:OrderBy(key) end

---@generic V
---@param name string
---@param fieldType `V`
---@builds-field 1 V
---@return self<T & built>
function RowQuery:WithField(name, fieldType) end

---@class RowSchema
RowSchema = {}

---@param name string
---@built-name 1
---@return RowSchema
function RowSchema.New(name) end

---@param name string
---@builds-field 1 string
---@return self
function RowSchema:AddString(name) end

---@param name string
---@builds-field 1 number
---@return self
function RowSchema:AddNumber(name) end

---@param name string
---@built-name 1
---@built-extends
---@return self
function RowSchema:Extend(name) end

---@return RowTable<built>
function RowSchema:Commit() end

---@return built[]
function RowSchema:ReadAll() end

---@return table<string, built>
function RowSchema:ReadByName() end

---@return built?
function RowSchema:ReadFirst() end

---@return fun(): number, built
function RowSchema:Iterate() end

---@return RowTable<built>
---@return built[]
function RowSchema:CommitWithRows() end

---@return built
function RowSchema:NewRow() end

---@return built & RowExtras
function RowSchema:NewRowWithExtras() end

---@return built | nil
function RowSchema:FindRow() end

---@return boolean
---@return RowTable<built>
function RowSchema:TryCommit() end

---@generic V
---@param name string
---@param default V
---@builds-field 1 V
---@return self
function RowSchema:AddDefault(name, default) end

---@class RowExtras
---@field note string

-- A builder without `@built-name`: the row has no name.
---@class PlainSchema
PlainSchema = {}

---@param name string
---@builds-field 1 string
---@return self
function PlainSchema:AddString(name) end

---@return RowTable<built>
function PlainSchema:Commit() end

---@return built[]
function PlainSchema:ReadRows() end

---@return built?
function PlainSchema:FindRow() end

-- Another file names this class.
RowSchema.New("SHARED_ROW"):AddString("label"):AddNumber("amount")

local own = RowSchema.New("OWN_ROW"):AddString("itemString"):AddNumber("quantity"):Commit()
--    ^ hover: (local) own: RowTable<OWN_ROW>
local ownItem, ownQty = own:GetMany("itemString", "quantity")
--    ^ hover: (local) ownItem: string
--             ^ hover: (local) ownQty: number
own:GetMany("quantty")
--          ^ diag: generic-constraint-mismatch

-- A builder under another name than its class, whose entry point returns `self`, called
-- on the class itself.
---@class Lib.RowBuilder
local Builder = {}

---@param name string
---@built-name 1
---@return self
function Builder.Create(name) return Builder end

---@param name string
---@builds-field 1 string
---@return self
function Builder:Add(name) return self end

---@return RowTable<built>
function Builder:Commit() end

function Builder:Preset()
    -- The method's own builder may come with fields.
    self:Add("one"):Commit():GetMany("other")
end

local _, ns = ...
ns.RowMaker = Builder

local created = Builder.Create("CREATED_ROW"):Add("name"):Commit()
--    ^ hover: (local) created: RowTable<CREATED_ROW>
created:GetMany("nope")
--              ^ diag: generic-constraint-mismatch
local direct = Builder:Add("name"):Commit()
--    ^ hover: (local) direct: RowTable<{name: string}>
direct:GetMany("nope")
--             ^ diag: generic-constraint-mismatch

-- Functions without a `@return`: what other files know of the types built here is what
-- these return.
---@return RowQuery<SHARED_ROW>
function NewSharedQuery() end

function QueryWithExtra()
    return NewSharedQuery():WithField("extra", "string")
end
function QueryWithTwoExtras()
    return QueryWithExtra():WithField("second", "number")
end
function QueryWithNamed(name)
    return NewSharedQuery():WithField("known", "string"):WithField(name, "number")
end
QueryWithExtra():First("typo")
--                     ^ diag: generic-constraint-mismatch

---@class RowBox<T>
---@field content T

---@return RowQuery<RowBox<number>>
function NewBoxQuery() end
function BoxQueryWithExtra()
    return NewBoxQuery():WithField("extra", "string")
end

---@generic T
---@param row T
---@param key keyof T
function ReadKey(row, key) end

---@generic T
---@param rows T[]
---@param key keyof T
function SortRows(rows, key) end

---@generic T
---@param row T
---@return RowQuery<T>
function QueryOf(row) end

-- Values, which code fills in ways their type doesn't show.
local Base = {}
function Base.Inherited() end
local function fill(row, key) row[key] = 1 end
function MakeRecord(key)
    local record = { width = 1, sub = { a = 1 } }
    fill(record, key)
    return record
end
function MakeObject()
    ---@diagnostic disable-next-line: undefined-global
    return setmetatable({ own = 1 }, { __index = Base })
end
function MakeMixedList()
    return { "a", "b", name = "z" }
end
function ReadBuiltRows()
    return PlainSchema:AddString("key"):ReadRows()
end
function FindBuiltRow()
    return PlainSchema:AddString("key"):FindRow()
end
function QueryOfRecord()
    return QueryOf(MakeRecord("x"))
end
