-- A file only building a field empty, scanned before the one filling it, reads what that
-- one puts there.
---@diagnostic disable: unused-local
local _, ns = ...

ns.late = {}
local late = ns.late
--    ^ hover: (local) late: table<string, number>
