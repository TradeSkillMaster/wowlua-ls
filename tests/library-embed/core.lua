---@diagnostic disable: unused-local, unused-function, create-global
-- `Lib:Embed(target)` (stubs/overrides/Embed.lua: `@narrows-arg 1`, returning
-- `T & Lib`) copies a library's methods onto `target`: a bare call statement retypes
-- the target from there on, whatever the callee expression (a `LibStub(...)` call,
-- a local holding the library). An unresolved method surfaces as undefined-field,
-- which the exhaustive diagnostic check turns into a failure.
local _, ns = ...

-- A global table the file embeds a library into, gives a method and exports
-- through the namespace (reader.lua reads the export).
EmbedTimers = setmetatable({}, {})
LibStub("AceTimer-3.0"):Embed(EmbedTimers)
function EmbedTimers:ScheduleFixed(func, delay)
    return self:ScheduleTimer(func, delay)
end
local timer = EmbedTimers
EmbedTimers:ScheduleFixed(function() end, 1)
--          ^ hover: (method) function EmbedTimers:ScheduleFixed(func: keyof self | function, delay: number)
ns.timer = timer
EmbedTimers:CancelAllTimers()

-- A local table, the library held by a local.
local AceEvent = LibStub("AceEvent-3.0")
local events = {}
AceEvent:Embed(events)
events:RegisterMessage("EMBED_MESSAGE", function() end)
-- ^ hover: (local) events: table & AceEvent {

-- A `---@class` table: its methods defined after the call see the embedded
-- methods through `self`.
---@class EmbedModule
local Module = {}
LibStub("AceTimer-3.0"):Embed(Module)
function Module:Start()
    self:ScheduleTimer("Tick", 1)
--  ^ hover: (param) self: EmbedModule & AceTimer-3.0 {
end
function Module:Tick() end

-- `self`: the rest of the method sees the embedded methods.
---@class EmbedSelfOwner
local SelfOwner = {}
function SelfOwner:Init()
    LibStub("AceConsole-3.0"):Embed(self)
    self:Print("ready")
    -- ^ hover: (param) self: EmbedSelfOwner & AceConsole-3.0 {
    self:RegisterChatCommand("embedcmd", "Init")
end

-- A field: every read of it sees the embedded methods, in sibling methods too.
---@class EmbedHolder
local Holder = {}
function Holder:Create()
    self.timers = {}
    LibStub("AceTimer-3.0"):Embed(self.timers)
end
function Holder:Stop()
    self.timers:CancelAllTimers()
    --   ^ hover: (field) timers: table & AceTimer-3.0 {
end

-- The value form: `Embed` returns its target.
local returned = LibStub("AceEvent-3.0"):Embed({})
returned:RegisterEvent("PLAYER_LOGIN")
-- ^ hover: (local) returned: table & AceEvent {
local sink = LibStub("LibSink-2.0"):Embed({})
sink:Pour("message", 1, 1, 1)
-- ^ hover: (local) sink: table & LibSink-2.0 {

-- Several libraries, one after another.
local multi = {}
LibStub("AceEvent-3.0"):Embed(multi)
LibStub("AceTimer-3.0"):Embed(multi)
multi:RegisterEvent("PLAYER_LOGIN")
multi:CancelAllTimers()
--^ hover: (local) multi: table & AceEvent & AceTimer-3.0 {

-- A method of another table that happens to share the name narrows nothing.
local Other = {}
---@param target table
---@return number
function Other:Embed(target) return 1 end
local plain = { value = 1 }
Other:Embed(plain)
local plainValue = plain.value
--    ^ hover: (local) plainValue: number

-- Writes through a target after the call reach its own table, embedded or not, so
-- they are checked against the fields its class declares.
---@class EmbedTyped
---@field count number
local typed = {}
LibStub("AceTimer-3.0"):Embed(typed)
typed.count = "many"
--            ^ diag: field-type-mismatch
---@class EmbedTypedOther
---@field count number
local typedOther = {}
Other:Embed(typedOther)
typedOther.count = "many"
--                 ^ diag: field-type-mismatch

-- Nor does a call whose receiver never resolves, and what follows is checked
-- against the target's own type all the same.
local kept = CreateFrame("Frame")
NoSuchLibrary:Embed(kept)
-- ^ diag: undefined-global
kept:SetAlpha("opaque")
--            ^ diag: type-mismatch
local keptAlpha = kept:GetAlpha()
--    ^ hover: (local) keptAlpha: number

-- `Mixin` through a local alias narrows like the global (`@narrows-arg` follows
-- the call's resolved callee).
local Mixin = Mixin
---@class EmbedMixinBase
local EmbedMixinBase = {}
function EmbedMixinBase:MixedIn() end
local mixed = {}
Mixin(mixed, EmbedMixinBase)
mixed:MixedIn()
--^ hover: (local) mixed: table & EmbedMixinBase {
