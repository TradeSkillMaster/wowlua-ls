---@diagnostic disable: unused-local, undefined-global
-- A library outside the addon (no `addonRoot`), writing through `for` loop
-- variables at file level: the writes are the loop's locals', never fields of a
-- global `db` (which a class of that name would carry onto every addon's `ns.db`),
-- and assigning a loop variable creates no global.
local registry = {}
local function each(t) return next, t end
local function RegisterDefaults() end

for db in each(registry) do
    db.RegisterDefaults = RegisterDefaults
    function db.ResetProfile() end
end

for LoopCounter = 1, 3 do
    LoopCounter = LoopCounter + 1
end
