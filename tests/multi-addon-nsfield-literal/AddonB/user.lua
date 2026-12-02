---@diagnostic disable: unused-local
-- Each field reads as this addon writes it, never as AddonA does.
---@class B_NS
local _, ns = ...

local data = ns.data
--    ^ hover: (local) data: { trees: table }
local trees = ns.data.trees
--    ^ hover: (local) trees: table
local config = ns.config
--    ^ hover: (local) config: B_Config {\n  height: number\n}
local names = ns.names
--    ^ hover: (local) names: { count: number }
local ids = ns.ids
--    ^ hover: (local) ids: number[]
local formatted = ns.Util.Format(1)
--    ^ hover: (local) formatted: string
local clamped = ns.Util.Clamp(2)
--    ^ hover: (local) clamped: number
local count = ns.Util.count
--    ^ hover: (local) count: number
local shape = ns.shape
--    ^ hover: (local) shape: {\n  a: number,\n  b: number\n}
local maybe = ns.maybe
--    ^ hover: (local) maybe: number[]?
local list = ns.list
--    ^ hover: (local) list: { first: number }
local size = ns.Util.Size()
--    ^ hover: (local) size: string
local total = ns.Util.total
--    ^ hover: (local) total: string
-- A wrong argument through this addon's own module table is still caught.
local bad = ns.Util.Clamp("x")
--                        ^ diag: type-mismatch
