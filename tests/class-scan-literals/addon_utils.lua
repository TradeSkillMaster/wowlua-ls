---@diagnostic disable: unused-local
local addonName, AddOn = ...
---@class LitAddon
AddOn = LibStub("AceAddon-3.0"):GetAddon(addonName)

function AddOn:Report()
    local guid = self.guid
    --    ^ hover: (local) guid: string?
    local printed = self.printed
    --    ^ hover: (local) printed: boolean
end
