---@diagnostic disable: unused-local, create-global
-- Literals the workspace build no longer types: their slots' harvests do
-- (round_literals_user.lua).
local _, ns = ...

-- The addon namespace, also a global, written through `self` in its methods.
RoundLiteralsNamespace = ns
function ns:RoundInit()
    self.roundCollecting = true
    self.roundMatch = ".+"
end

-- A field the workspace adds to a built-in class's table (`LibStub` is one in
-- the stubs), as a library's own copy of LibStub does.
LibStub.roundMinor = 2

-- A constructor's string-keyed entry reads as its named twin does.
local keyed = { ["flag"] = true, named = true }
local keyedFlag = keyed.flag
--    ^ hover: (local) keyedFlag: boolean
