---@diagnostic disable: unused-local
local _, ns = ...

---@class LitCredit
---@field name string
---@field color LitColor

---@type LitCredit[]
local credits = {
    { name = "a", color = ns.Colors.Red },
    { name = "b", color = ns.Colors.Blue },
}

---@param color LitColor
local function paint(color) end
paint(ns.Colors.Red)
local red = ns.Colors.Red
--    ^ hover: (local) red: string
