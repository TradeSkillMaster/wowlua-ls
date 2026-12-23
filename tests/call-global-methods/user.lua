---@diagnostic disable: unused-local
CallFrame:Hide()
CallFrame:SetBackdrop(nil)
CallFrame:Refresh("yes")
--        ^ hover: (method) function CallFrame:Refresh(force: boolean)\n  -> number  def: external
--                ^ diag: type-mismatch
CallFrame:Extra("one")
--              ^ diag: type-mismatch
CallFrame.Say(5)
--            ^ diag: type-mismatch
CallFrame.pool.Acquire()
local limit = CallFrame.limit
--    ^ hover: (local) limit: number
local shown = CallFrame.shown
--    ^ hover: (local) shown: boolean

-- The frame is passed where the game takes one.
CreateFrame("Frame", nil, CallFrame)

CallFrameAlias:Hide()
CallFrameAlias:Refresh("yes")
--                     ^ diag: type-mismatch

GuardedFrame:Press()
GuardedFrame:Click()
GuardedFrame:Pres()
--           ^ diag: undefined-field

CallWidgetGlobal:Draw()
CallWidgetGlobal:Move()
CallWidgetGlobal:Nope()
--               ^ diag: undefined-field
CallShapeGlobal.Draw()
CallShapeGlobal:Move()
CallTableGlobal:Move()
CallTableGlobal:Nope()
--              ^ diag: undefined-field
CallMixinGlobal:Base()
CallMixinGlobal:Move()

-- The same through the local holding a frame created by name.
CallLocalFrame:Hide()
CallLocalFrame:SetBackdrop(nil)
CallLocalFrame:Refresh("yes")
--             ^ hover: (method) function CallLocalFrame:Refresh(count: number)\n  -> string  def: external
--                     ^ diag: type-mismatch
CallLocalFrame.Say(5)
--                 ^ diag: type-mismatch
local localLimit = CallLocalFrame.limit
--    ^ hover: (local) localLimit: number
local localShown = CallLocalFrame.shown
--    ^ hover: (local) localShown: number
local cooldown = C_Spell.GetSpellCooldown(1)
if cooldown and not CallLocalFrame.IsSecret(cooldown.duration) and cooldown.duration > 0 then print(1) end

CallLocalPanel:Fill("x")
--                  ^ diag: type-mismatch
CallBlockOne:Set("x")
--               ^ diag: type-mismatch
CallBlockTwo:Set(5)
--               ^ diag: type-mismatch
CallMovedFrame:Set("x")
--             ^ diag: undefined-field
CallShadowedFrame:Set("x")
--                ^ diag: undefined-field

-- A `@secret-guard` defined by the frame's name, also through another local.
if cooldown and not CallFrame.IsSecret(cooldown.duration) and cooldown.duration > 0 then print(1) end
local callFrame = CallFrame
if cooldown and not callFrame.IsSecret(cooldown.duration) and cooldown.duration > 0 then print(1) end
if cooldown and cooldown.duration > 0 then print(1) end
--                       ^ diag: secret-comparison
