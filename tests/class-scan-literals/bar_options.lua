---@diagnostic disable: unused-local
local _, ns = ...

---@class LitDummyBar: LitBar
local dummy = ns.NewBar()
--    ^ hover: (local) dummy: LitDummyBar {\n  small: boolean,\n  Enlarge: fun(self: LitBar),\n  Shrink: fun(self: LitBar),\n  enlarged: boolean?\n}

---@type LitBar
local huge = ns.NewBar()
huge.enlarged = true
