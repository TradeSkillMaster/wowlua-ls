---@diagnostic disable: create-global
-- Globals a call creates, which this file and another give methods and fields by
-- name: every file reads both what the call returns and what the files write.
CallFrame = CreateFrame("Frame", nil, UIParent, "BackdropTemplate")
CallFrame.limit = 5
CallFrame.pool = {}
function CallFrame.pool.Acquire() end

---@param force boolean
---@return number
function CallFrame:Refresh(force)
    self:Hide()
    self:Extra(1)
    self.shown = force
    return 1
end

---@param text string
function CallFrame.Say(text) print(text) end

-- Reads what the other file writes.
CallFrame:Extra("one")
--              ^ diag: type-mismatch

GuardedFrame = GuardedFrame or CreateFrame("Button")
function GuardedFrame:Press() self:Click() end
GuardedFrame:Pres()
--           ^ diag: undefined-field

-- Another name for the same frame.
CallFrameAlias = CallFrame

---@secret-guard v is-secret
function CallFrame.IsSecret(v) return issecretvalue(v) end
local cooldown = C_Spell.GetSpellCooldown(1)
if cooldown and not CallFrame.IsSecret(cooldown.duration) and cooldown.duration > 0 then print(1) end
