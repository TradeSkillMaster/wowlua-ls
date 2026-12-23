---@diagnostic disable: create-global, unused-local
-- Globals holding more than what files define on them.

-- A library whose object the call doesn't type, reached by the global's name.
local Lib, oldMinor = LibStub:NewLibrary("OpenCallLib-1.0", 1)
_G.OpenCallLib = Lib
function Lib:Core() end
function OpenCallLib.Named() end

---@return any
function NewOpenObject() return {} end
OpenObject = NewOpenObject()
function OpenObject:Added() self:Embedded() end

-- A table whose metatable has the rest.
OpenProxy = setmetatable({}, { __index = function(_, key) return key end })
function OpenProxy:Own() return self.anything end
print(OpenProxy.whatever)

-- Fields written through the frame's local, with values this file can't type.
local btn = CreateFrame("Frame", "OpenButton")
btn.func = function(self, v) return v end
local function set(v) btn.param = v end
set(1)
function btn:Configure(cfg) self.cfg = cfg end

-- A frame reading defaults through a metatable.
local defaults = CreateFrame("Frame", "OpenDefaults")
setmetatable(defaults, { __index = { size = 5 } })
function defaults:Go() print(self.size) end
print(defaults.size)
defaults:Typo()
--       ^ diag: undefined-field

-- A method replacing the frame's own.
CallOverride = CreateFrame("Frame")
---@param extra number
function CallOverride:Hide(extra) print(extra) end
---@param flag boolean
---@return string
function CallOverride:Show(flag) print(flag) return "a" end
CallOverride:Hide("x")
--                ^ diag: type-mismatch
local own = CallOverride:Show(true)
--    ^ hover: (local) own: string

-- The game puts the parent's name for `$parent`: `open_user.lua`'s is another frame.
local text = CreateFrame("Frame", "$parentText", UIParent)
function text:OnlyOne() end
