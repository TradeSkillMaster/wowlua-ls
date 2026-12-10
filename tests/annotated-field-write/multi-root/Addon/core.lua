---@diagnostic disable: undefined-global
-- The namespace's saved-variable table is typed by a `---@type` on its write in
-- a method (`self.db = FixSavedDB`), which the scan sees only exist, and other
-- files write fields through it (`toggle.lua`): the class still types it there
-- (`user.lua`), as here.
local _, ns = ...

---@class FixDB
---@field enabled boolean
---@field mode string
---@field excluded table<string, true>

function ns:InitDB()
    if not FixSavedDB then
        FixSavedDB = {}
    end
    --- @type FixDB
    self.db = FixSavedDB
    -- A field no other file writes through.
    --- @type FixDB
    self.backup = FixBackupDB
end
