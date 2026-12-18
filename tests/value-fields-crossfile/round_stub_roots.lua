---@diagnostic disable: unused-local
-- Writes onto tables a built-in stub declares (round_stub_roots_user.lua): a literal
-- written over a field the stub declares leaves the stub's declaration (a library's
-- own test overwriting a method), and a field the workspace adds is a slot its
-- writes type, as on a workspace table.
LibStub.IterateLibraries = 123

local kinds = { first = 1, second = "two" }
C_Timer.RoundKinds = kinds
C_Timer.RoundPrefix = "RND"
