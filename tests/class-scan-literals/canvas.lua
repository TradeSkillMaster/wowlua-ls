---@diagnostic disable: unused-local
-- A field first written an empty table, then a record of pages: a read under a
-- run-time key is one of the pages.
---@class LitCanvas
local Canvas = {}
Canvas.pages = {}

function Canvas:Create()
    self.pages = {
        general = { label = "General" },
        mail = { label = "Mail" },
    }
end

---@param name string
function Canvas:Show(name)
    local page = self.pages[name]
    --    ^ hover: (local) page: {label: string}?
end
