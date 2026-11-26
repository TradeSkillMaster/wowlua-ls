---@diagnostic disable: unused-local
-- Other files read what core.lua exported after embedding a library: the namespace
-- slot carries the embedded library's methods beside the global's own (a method
-- defined after the call is the global's, not the library's).
local _, ns = ...

local timer = ns.timer
--    ^ hover: (local) timer: EmbedTimers & AceTimer-3.0 {
local handle = timer:ScheduleTimer(function() end, 1)
timer:CancelTimer(handle)
timer:ScheduleFixed(function() end, 2)
--     ^ hover: (method) function EmbedTimers:ScheduleFixed(func: keyof self | function, delay: number)
