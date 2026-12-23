-- Callers in another file see the types the override's own file gives it.
---@diagnostic disable: unused-local
local _, ns = ...

local child, other = ns.Child, ns.Other

child:SetWidth("wide", 5, 6)
--    ^ hover: (method) function OvpChild:SetWidth(width: number, name?: string, ...: boolean)
--             ^ diag: type-mismatch
--                     ^ diag: type-mismatch
--                        ^ diag: type-mismatch
child:SetWidth()
-- ^ diag: missing-parameter
child:SetWidth(5)

child:OnClick(5, "LeftButton")
--    ^ hover: (method) function OvpChild:OnClick(row: OvpRow, button: string)
--            ^ diag: type-mismatch
child:__init(5, 6, 7)
--    ^ hover: (method) function OvpChild:__init(name, parent: OvpRow, extra)
--              ^ diag: type-mismatch
child.Static("x")
--           ^ diag: type-mismatch
child:Each(function(row, index)
    local r, i = row, index
    --           ^ hover: (param) row: OvpRow {\n  id: number\n}
    --                ^ hover: (param) index: number
end)
child:Kind("c", {})
--         ^ diag: type-mismatch
local picked = child:Pick(ns.Row, {})
--    ^ hover: (local) picked: OvpRow {\n  id: number\n}
child:Pick("row", {})
--    ^ diag: generic-constraint-mismatch
child:Resize(5)
child:Anchor(5)
child:onHide(5)
--           ^ diag: type-mismatch

other:SetWidth("wide")
--             ^ diag: type-mismatch
other:OnClick()
other:OnClick(5)
--    ^ hover: (method) function OvpOther:OnClick(row?: OvpRow)
--            ^ diag: type-mismatch
other:Resize()
other:__init(1, 2)

ns.RowPool:Release("x", {})
--         ^ hover: (method) function OvpRowPool:Release(obj: OvpRow, all: OvpRow[])
--                 ^ diag: type-mismatch

other:Loose(5, { "x" }, "top", 1)
other:Run(nil, false)
child:Run()
-- ^ diag: missing-parameter

local defaults = ns.Defaults
defaults:Resize()
defaults:Clamp()
defaults:SetWidth("wide")
--                ^ diag: type-mismatch
defaults:Each(5)
--            ^ diag: type-mismatch
ns.Split:SetWidth("wide")
--                ^ diag: type-mismatch

---@type OvpSubHook<fun(a: number, b: string)>
local hook = ns.hook
hook:Call("x", 1)
--        ^ diag: type-mismatch
--             ^ diag: type-mismatch
hook:Call(1, "x")
