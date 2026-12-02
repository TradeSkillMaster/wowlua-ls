---@diagnostic disable: unused-local
-- AddonA and AddonB are separate addon roots writing same-named namespace fields,
-- one addon typing a field (a `@class` local, an inline `---@class`, a `---@type`)
-- and the other writing it a plain table. The combined namespace table holds one
-- type per field name, the typed one; the addon writing the plain table must not
-- take it as its field's declared type (`field-type-mismatch` and `missing-fields`
-- on its own write) — see AddonB/data.lua.
local _, ns = ...

---@class A_Data
---@field sets table
local data = {}
data.sets = {}
ns.data = data
-- ^ hover: (field) data: A_Data {\n  sets: table\n}

-- A plain table where AddonB declares `B_Config` on its write.
ns.config = { width = 1 }
-- ^ hover: (field) config: {\n  depth: number,\n  width: number\n}

---@type string[]
ns.names = {}

-- Both addons declare their own list type; each shows its own.
---@type string[]
ns.ids = {}
-- ^ hover: (field) ids: string[]

-- AddonB declares its own shape / a nilable list on these.
---@type string[]
ns.shape = {}

---@type string[]
ns.maybe = {}

-- Declared twice by this addon (again in more.lua): the copy keeps what this
-- addon writes through it there.
---@type {a: number}
ns.opts = { a = 1 }
