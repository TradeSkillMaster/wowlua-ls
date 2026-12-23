---@diagnostic disable: unused-function, unused-local, create-global, missing-return
-- What the name in a `@see` refers to: hover and go-to-definition on the comment.
-- Requires: --with-stubs

---@class SeeCodec
---@field level number How hard to compress.
---@field done fun(ok: boolean) Called when finished.
local SeeCodec = {}

---Encodes a string.
---@param str string
---@return string
function SeeCodec:Encode(str) return str end

---@alias SeeMode "fast"|"small"

---@class See-1.0.Column

local seeTables = { inner = { depth = 1 } }

function SeeGlobal() end

-- Built-in functions, methods and constants.

--- @see CreateFrame
--       ^ hover: (global) function CreateFrame(  def: external
local function builtin() end

---@see assert
--      ^ hover: (global) function assert(  def: external
---@see string.format
--             ^ hover: (function) function stringlib.format(  def: external
---@see Frame:SetScript
--             ^ hover: (method) function Frame:SetScript(  def: external
---@see Frame:SetScript
--      ^ hover: (class) Frame  def: external
---@see Enum.ItemQuality.Common
--                       ^ hover: (field) Common: number = 1  def: external
---@see CreateFrame: makes one
--      ^ hover: (global) function CreateFrame(  def: external
---@see _G.CreateFrame
--         ^ hover: (global) function CreateFrame(  def: external
local function builtins() end

-- This file's own names, one declared further down included.

---@see SeeCodec:Encode
--               ^ hover: (method) function SeeCodec:Encode(str: string)  def: local
---@see SeeCodec:Encode(str) for how
--               ^ hover: (method) function SeeCodec:Encode(str: string)  def: local
---@see SeeCodec.level
--               ^ hover: (field) level: number  doc: How hard to compress.  def: local
---@see SeeCodec.done
--               ^ doc: Called when finished.  def: local
---@see SeeMode
--      ^ hover: (alias) SeeMode = "fast" | "small"  def: local
---@see See-1.0.Column
--      ^ hover: (class) See-1.0.Column  def: local
---@see seeTables.inner.depth
--                      ^ hover: (field) depth: number  def: local
---@see SeeGlobal
--      ^ hover: (global) function SeeGlobal()  def: local
---@see seeLater
--      ^ hover: (local) function seeLater()  def: local
local function own() end

local function seeLater() end

-- A local in scope is what the name means, not the global it hides.
do
    local function assert() end
    ---@see assert
    --      ^ hover: (local) function assert()  def: local
    local function shadowed() end
end

-- A block's first comment is in the block: its locals and the function's
-- parameters are in scope.
local function outer(seeParam)
    ---@see seeInner
    --      ^ hover: (local) seeInner: number  def: local
    ---@see seeParam
    --      ^ hover: (param) seeParam: ?  def: local
    local function first() end
    local seeInner = 1
    return seeInner, seeParam
end

-- Nothing to go to: a URL, a file path, a name nothing declares, a member the
-- class lacks, and the description after the name.

---@see https://example.com/CreateFrame
--      ^ hover: <missing>  def: None
---@see https://example.com/CreateFrame
--                          ^ hover: <missing>  def: None
---@see src/codec.c:CreateFrame
--      ^ hover: <missing>  def: None
---@see NoSuchName
--      ^ hover: <missing>  def: None
---@see SeeCodec:NoSuchMethod
--               ^ hover: <missing>  def: None
---@see SeeCodec the assert function
--                   ^ hover: <missing>  def: None
local function nothing() end

-- Only a `@see` names variables: other comments don't.

---@deprecated Use CreateFrame
--                   ^ hover: <missing>  def: None
local function prose() end
