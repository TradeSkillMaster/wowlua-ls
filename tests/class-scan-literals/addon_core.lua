-- The addon's `@class` on the object every file gets from AceAddon, its fields
-- written through `self` in its methods: they are the addon's fields, read
-- alike in every file, a `nil` one file writes included.
local addonName, AddOn = ...
---@class LitAddon
AddOn = LibStub("AceAddon-3.0"):GetAddon(addonName)

function AddOn:OnInit()
    C_Timer.After(1, function()
        self.guid = nil
        --   ^ hover: (field) guid: string?
        self.printed = false
    end)
end
