-- The classes `typed.lua` and `called.lua` write.
---@diagnostic disable: create-global

---@class Dimmer
---@field level number
---@field owner string!
---@field anything any
---@field OnChange fun(level: number)
---@field OnReset? fun(level: number)
local Dimmer = {}
---@return Dimmer
function MakeDimmer() return Dimmer end

---@class Fader
---@field level number
---@field owner string!
---@field anything any
---@field OnChange fun(level: number)
---@field OnReset? fun(level: number)
local Fader = {}
---@return Fader
function MakeFader() return Fader end

-- The classes `casts.lua` and `functions.lua` write.

---@class Shelf
---@field name string
Shelf = {}

---@class Panel
---@field title string
---@field Refresh fun(self: Panel)
---@field Select fun(self: Panel, id: number)
---@field GetText fun(self: Panel): string
---@field GetRegion fun(self: Panel): Frame
Panel = {}
---@return Panel
function MakePanel() return Panel end

---@class PlateUnit
---@field shown boolean

---@class Plate : table
---@field unit PlateUnit

---@class PlateAddon : table
---@field Check fun(plate: table, added: boolean)
---@field Reset fun(plate: Plate)
---@return PlateAddon
function MakePlateAddon() return {} end

local _, ns = ...
---@class FieldWriteApi
---@field GetCount fun(): number
ns.FieldWriteApi = {}
