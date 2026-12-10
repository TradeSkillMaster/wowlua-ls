local _, ns = ...

function ns:Read()
    local db = self.db
    --    ^ hover: (local) db: FixDB {
    local mode = self.db.mode
    --    ^ hover: (local) mode: string
    local excluded = ns.db.excluded
    --    ^ hover: (local) excluded: table<string, true>
    local backup = ns.backup
    --    ^ hover: (local) backup: FixDB {
    -- Not a field of the class (no field a loop's variable writes in another
    -- addon's library, `Vendor/registry.lua`).
    local defaults = self.db.RegisterDefaults
    --                       ^ diag: undefined-field
    return db, mode, excluded, backup, defaults
end
