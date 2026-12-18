local addonName, AddOn = ...
---@class LitAddon
AddOn = LibStub("AceAddon-3.0"):GetAddon(addonName)

---@param guid string
function AddOn:Update(guid)
    if self.guid ~= guid then
        self.guid = guid
    end
    if not self.printed then
        self.printed = true
    end
end
