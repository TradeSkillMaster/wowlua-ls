---@diagnostic disable: unused-local, unused-function
-- Requires: --with-stubs
--
-- A value this file writes to a global a built-in stub declares that resolves to
-- `nil` (a plain `X = nil`, a saved original that only reads `nil` restored)
-- leaves the global the stub's type, as every other file reads it. Any other value
-- types the global as written. The file's write is still the global's definition.

-- (1) Reported shape: a saved original restored inside a function, from a field
--     only ever written `nil`, and the global passed on at file level.
local Lib = {}
Lib.ORIG_Send = nil

local function Restore()
    _G.SendChatMessage = Lib.ORIG_Send
    --  ^ hover: (global) function SendChatMessage(  def: local
end

---@param f fun(...)
local function Perform(f, ...) return f(...) end

Perform(_G.SendChatMessage, "hi", "SAY")
local viaG = _G.SendChatMessage
--              ^ hover: (global) function SendChatMessage(  def: local
local bare = SendChatMessage
--           ^ hover: (global) function SendChatMessage(  def: local

-- (2) A bare write of `nil` at file level, and the `_G["X"]` form.
UnitLevel = nil
local level = UnitLevel
--            ^ hover: (global) function UnitLevel(name: string)
_G["UnitClass"] = nil
local class = UnitClass
--            ^ hover: (global) function UnitClass(unit: UnitToken)

-- (3) Written `nil` in one function, read in another.
local function Clear()
    GetTime = nil
end
local function Elapsed(start)
    local now = GetTime
    --          ^ hover: (global) function GetTime()
    return now() - start
end

-- (4) A value that isn't `nil` types the global as written: a constant keeps its
--     literal, a table the file builds is the file's own (its fields included,
--     not the stub's class), a value of another type stays that type, and an
--     `X = X or function … end` fallback stays the bare `function` its
--     `function or function` is (or-polyfill.lua).
OKAY = "Fine"
local okay = OKAY
--           ^ hover: (global) OKAY: string = "Fine"
if not _G.CallbackRegistryMixin then
    _G.CallbackRegistryMixin = {}
end
local Registry = _G.CallbackRegistryMixin
--    ^ hover: (local) Registry: {
Registry.flag = 1
local flag = Registry.flag
--                    ^ hover: (field) flag: number
NORMAL_FONT_COLOR_CODE = {}
local code = NORMAL_FONT_COLOR_CODE
--           ^ hover: (global) NORMAL_FONT_COLOR_CODE: table
UnitGUID = UnitGUID or function(unit, extra) return nil end
local guid = UnitGUID
--           ^ hover: (global) UnitGUID: function
guid("player", "extra")
-- A value that reads `nil` only until the resolution settles is what types the
-- global: the merge of `nil` and an `any` value is `any`, not the stub's
-- zero-parameter function, so the extra argument isn't reported.
---@type any
local anyLib = 1
local savedTime = nil
if anyLib.ready then savedTime = anyLib end
GetServerTime = savedTime
local serverTime = GetServerTime
--                 ^ hover: (global) GetServerTime: any
GetServerTime("extra")

-- (5) Negative controls. An author annotation on the write types it as written…
---@type number
UnitHealth = 5
local health = UnitHealth
--             ^ hover: (global) UnitHealth: number = 5

-- …a function definition is its own type…
function UnitName(unit)
    return "name"
end
local name = UnitName
--           ^ hover: (global) function UnitName(unit)

-- …a local of the same name isn't the global, also when it's declared in the
-- global's own scope after a write of the global…
local UnitRace = nil
local race = UnitRace
--           ^ hover: (local) UnitRace: nil
UnitSex = UnitSex
local UnitSex = UnitSex
UnitSex = nil
local sex = UnitSex
--          ^ hover: (global) UnitSex: nil

-- …and a global no stub declares reads what this file writes.
StubGlobalWriteOwn = nil
-- ^ diag: create-global
local own = StubGlobalWriteOwn
--          ^ hover: (global) StubGlobalWriteOwn: nil
