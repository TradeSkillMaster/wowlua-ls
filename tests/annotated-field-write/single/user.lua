local _, ns = ...

-- A `---@type` on a method's write of a namespace field types it in other files.
function ns:Use()
    local db = self.db
    --    ^ hover: (local) db: SingleDB {
    local viaNs = ns.db
    --    ^ hover: (local) viaNs: SingleDB {
    return db.enabled, viaNs
end
