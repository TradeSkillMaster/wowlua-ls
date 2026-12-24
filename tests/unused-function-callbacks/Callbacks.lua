-- Functions nothing in the workspace's Lua references. The ones the game or a
-- library calls by name aren't unused; each `Unused*` beside them is.
local _, ns = ...

-- Two tables defining a method that takes `self` already exempt each other, so a
-- callback defined twice here has at most one definition that does.

-- AceAddon calls the lifecycle methods it finds on an addon or module.
local Addon = LibStub("AceAddon-3.0"):NewAddon("CallbackAddon", "AceEvent-3.0")
ns.Addon = Addon
function Addon.OnInitialize() end
function Addon.OnModuleCreated() end

local Module = Addon:NewModule("CallbackModule")
function Module.OnDisable() end
function Module:UnusedModuleMethod() end

-- An addon held in a field, and a table made into one.
ns.core = LibStub("AceAddon-3.0"):NewAddon("FieldAddon")
function ns.core:OnInitialize() end
ns.core.OnEnable = function(self) end
function ns.core.OnDisable() end
function ns.core:UnusedFieldMethod() end
ns.object = {}
LibStub("AceAddon-3.0"):NewAddon(ns.object, "ObjectAddon")
function ns.object.OnEnable() end
function ns.object:UnusedObjectMethod() end
GlobalObject = {}
LibStub("AceAddon-3.0"):NewAddon(GlobalObject, "GlobalObjectAddon")
---@class ObjectClass
ObjectClass = {}
LibStub("AceAddon-3.0"):NewAddon(ObjectClass, "ObjectClassAddon")

---@class AnnotatedAddon : AceAddon
AnnotatedAddon = {}
AnnotatedAddon.OnEnable = function() end
function AnnotatedAddon:UnusedAnnotatedMethod() end

-- The lifecycle names mean nothing on a table AceAddon doesn't know.
---@class PlainTable
PlainTable = {}
function PlainTable:OnDisable() end

-- A workspace base class declares its callbacks with `@field`; a declaration on
-- the class itself says nothing about who calls the method.
---@class PluginBase
---@field OnLoaded? fun(self)
---@field OnRefresh? fun(self)

---@class Plugin : PluginBase
---@field UnusedDeclaredOnSelf fun(self)
Plugin = {}
function Plugin:OnLoaded() end
function Plugin.OnRefresh() end
function Plugin:UnusedDeclaredOnSelf() end

-- An override of a built-in method, which its callers reach through the parent.
---@class SpacerFrame : Frame
SpacerFrame = {}
function SpacerFrame:GetHeight() return 0 end
function SpacerFrame:UnusedSpacerMethod() end

-- A parent's static function is called through the parent, not its subclass.
---@class FactoryBase
FactoryBase = {}
function FactoryBase.Create() end
---@class Factory : FactoryBase
Factory = {}
function Factory.Create() end
FactoryBase.Create()

-- Event frames dispatch by the event's name.
local events = CreateFrame("Frame")
ns.events = events
events:SetScript("OnEvent", function(self, event, ...) self[event](self, ...) end)
function events:PLAYER_LOGIN() end
function events.PLAYER_REGEN_ENABLED() end
function events:UNUSED_NOT_AN_EVENT() end

-- Called from Callbacks.xml.
---@class CallbackFrameMixin
CallbackFrameMixin = {}
function CallbackFrameMixin:OnDragStart() end
function CallbackFrameMixin:Expand() end
function CallbackFrameMixin:Collapse() end
function CallbackFrameMixin.Expanded() end
function CallbackFrameMixin:UnusedMixinMethod() end
function CallbackFrameMixin.OnDragStop(frame) end
function CallbackFrameMixin.ViaLocal(frame) end
function CallbackFrameMixin.ViaField(frame) end
---@class Panels
Panels = {}
function Panels.Toggle() end
function Panels.ViaBrackets() end
function Panels.ViaKeyValue() end
function Panels.UnusedPanelFunction() end
-- XML knows the addon's namespace by the global holding it.
CallbacksNamespace = ns
function ns.ViaNamespace() end
function ns.UnusedNamespaceFunction() end
function Callbacks_ViaKeyValue() end
function Callbacks_ViaG() end
function Callbacks_OnClick() end
function Callbacks_OnShow() end
function Callbacks_PostClick() end
function Callbacks_UnusedOnHide() end

-- Named by Callbacks.toc.
function Callbacks_OnCompartmentClick() end
function Callbacks_OnCompartmentEnter() end
function Callbacks_UnusedOnCompartmentLeave() end
