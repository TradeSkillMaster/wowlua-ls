---@diagnostic disable: unused-local
-- A nested addon root inside AddonB: its files are its own addon's, so its
-- `Plugin_List` doesn't type AddonB's `ns.list` (AddonB/data.lua).
local _, ns = ...

---@class Plugin_List
---@field size number
local list = { size = 0 }
ns.list = list
local mine = ns.list
--    ^ hover: (local) mine: Plugin_List {\n  size: number\n}
