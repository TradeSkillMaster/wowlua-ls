---@diagnostic disable: unused-local
-- The sibling root, whose namespace is a `@class`. Its plain-table writes of the
-- fields AddonA types must not be checked against AddonA's types.
---@class B_NS
local _, ns = ...

ns.data = {
-- ^ hover: (field) data: {\n  trees: table\n}
    trees = {},
}

-- Filled in util.lua.
ns.Util = {}

---@class B_Config
---@field height number
ns.config = { height = 2 }

ns.names = { count = 0 }
-- ^ hover: (field) names: {\n  count: number\n}

---@type number[]
ns.ids = {}
-- ^ hover: (field) ids: number[]

---@type {a: number}
ns.shape = { a = 1 }

---@type number[]?
ns.maybe = {}

-- The nested addon root in Plugin/ types its own `ns.list`.
ns.list = { first = 1 }
