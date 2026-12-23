---@diagnostic disable: unused-local
-- Functions defined through a local alias of a global table, the addon namespace or
-- a class are checked in other files as ones defined by its name are.
local _, ns = ...

AliasAddon.Repeat(5, 2)
--         ^ hover: (field) function Repeat(s: string, count: number)\n  -> string  def: external
--                ^ diag: type-mismatch
AliasAddon:Lookup(5)
--         ^ hover: (method) function Lookup(key: string)\n  -> number
--                ^ diag: type-mismatch
AliasAddon.Old()
--         ^ diag: deprecated
AliasAddon.Length(5)
--                ^ diag: type-mismatch
AliasAddon.Double("x")
--                ^ diag: type-mismatch
local limit = AliasAddon.limit
--    ^ hover: (local) limit: number
AliasOwn.Trim(5)
--            ^ diag: type-mismatch
ns.Format(5)
--        ^ diag: type-mismatch
ns.Count(5)
--       ^ diag: type-mismatch
ns.widget:SetWidth("wide")
--                 ^ diag: type-mismatch

-- The guard another file defines proves the value readable.
local function remaining(spellID)
    local info = C_Spell.GetSpellCooldown(spellID)
    if info and not AliasAddon.IsSecret(info.duration) and info.duration > 0 then
        return info.duration
    end
    return info and info.startTime > 0
--                                 ^ diag: secret-comparison
end
print(remaining(1))

-- What `core.lua` defines through a reassigned local isn't the global's: not checked.
AliasOwn.Lost("x")
