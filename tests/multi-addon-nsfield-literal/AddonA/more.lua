---@diagnostic disable: unused-local
-- Fills the `config` table data.lua writes, which AddonB types `B_Config`.
local _, ns = ...

ns.config.depth = 3
--        ^ hover: (field) depth: number

---@type {a: number, c: string}
ns.opts = { a = 1, c = "" }
ns.opts.b = 2
