-- The namespace's local, given another object.
local addonName, Core = ...
---@class ReassignedAddon : AceAddon
Core = LibStub("AceAddon-3.0"):GetAddon(addonName)
function Core:OnModuleCreated() end
function Core:UnusedReassignedMethod() end
