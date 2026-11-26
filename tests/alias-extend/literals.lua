---@diagnostic disable: unused-local, unused-function
-- Workspace aliases extended across files; checked with and without the stubs.

---@type XaMode
local mode = "a"
--    ^ hover: (local) mode: "a" | "b"

---@param u XaUnit
local function unit(u) end
unit("")
--    ^ comp: x, y

---@param u XoUnit
local function opaqueUnit(u) end
opaqueUnit("")
--          ^ comp: x, y

-- A case-insensitive alias extended in another file stays case-insensitive.
---@param m XcMode
local function ciMode(m) end
ciMode("alpha")
ciMode("Beta")
ciMode("gamma")
--     ^ diag: type-mismatch
