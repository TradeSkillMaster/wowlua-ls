-- Writes fields through the namespace's `db`, making it a table other files fill.
local _, ns = ...

function ns:Toggle()
    local db = ns.db
    db.enabled = not db.enabled
end

---@param mode string
function ns:SetMode(mode)
    self.db.mode = mode
end
