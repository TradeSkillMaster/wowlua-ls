---@diagnostic disable: unused-local
-- Each field reads as this addon writes it, never as AddonB does.
local _, ns = ...

local data = ns.data
--    ^ hover: (local) data: A_Data {\n  sets: table\n}
local config = ns.config
--    ^ hover: (local) config: {\n  depth: number,\n  width: number\n}
local names = ns.names
--    ^ hover: (local) names: string[]
local ids = ns.ids
--    ^ hover: (local) ids: string[]
local util = ns.Util
--    ^ hover: (local) util: A_Util {\n  secret: string,\n  Bar: fun(),\n  Size: fun(): number,\n  total: number\n}
local depth = ns.config.depth
--    ^ hover: (local) depth: number
local b = ns.opts.b
--    ^ hover: (local) b: number
local size = ns.Util.Size()
--    ^ hover: (local) size: number
local total = ns.Util.total
--    ^ hover: (local) total: number
