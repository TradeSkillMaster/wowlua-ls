---@diagnostic disable: create-global
-- Globals holding a table made elsewhere, which another file adds functions to through
-- a local: what they hold still types them.
---@class AliasFramework
local framework = {}
AliasFrameworkGlobal = framework
---@param n number
---@return string
function framework:Set(n) return tostring(n) end

AliasShared = {}
---@param n number
function AliasShared:Set(n) print(n) end
AliasSharedToo = AliasShared
