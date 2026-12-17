---@diagnostic disable: unused-local, missing-return
-- Fields assigned a local are typed by what the local holds in this file — a call
-- (whose callee may name a class by its argument, or declare its return in this
-- file) or a literal — as the file's analysis types it, never by the scan's reading
-- of the local's initializer (round_locals_user.lua).
RoundLocals = {}

---@class RoundStatus
---@field OK number

---@generic T
---@param name `T`
---@param values table
---@return T
function RoundNewEnum(name, values) end

local STATUS = RoundNewEnum("RoundStatus", { OK = 1 })
RoundLocals.Status = STATUS

---@class RoundRecord
---@field id number

---@return RoundRecord
function RoundLocals.MakeRecord() end

local record = RoundLocals.MakeRecord()
RoundLocals.Current = record

---@generic T
---@param value T
---@return T
function RoundLocals.Same(value) return value end

local same = RoundLocals.Same(4)
RoundLocals.Count = same

local PREFIX = "RND"
RoundLocals.Prefix = PREFIX
local VERSION = 3
RoundLocals.Version = VERSION

-- A call the file's analysis types: a hover listing the table in another file
-- shows its type, not the build's placeholder (round_locals_list.lua).
RoundLocals.Frame = CreateFrame("Frame")

-- A namespace table another file builds empty, filled here through a local bound
-- to it (round_locals_shared.lua).
local _, ns = ...
local MINOR = 7
local shared = ns.RoundShared
shared.version = MINOR
