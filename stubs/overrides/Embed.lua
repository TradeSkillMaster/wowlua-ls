---@meta _
-- `Embed(target)` of the embeddable libraries (Ace3's, LibSink-2.0) copies the
-- library's mixin methods onto `target` and returns it. The generic return types
-- `local obj = LibStub("AceTimer-3.0"):Embed({})`, and `@narrows-arg 1` retypes the
-- target of a bare `LibStub("AceTimer-3.0"):Embed(obj)` statement as
-- `obj & AceTimer-3.0` from there on. (AceEvent-3.0's is in `AceEvent-3.0.lua`.)

---@class AceBucket-3.0
local AceBucket = {}

--- Mix the bucket methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceBucket-3.0
function AceBucket:Embed(target) end

---@class AceComm-3.0
local AceComm = {}

--- Mix the comm methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceComm-3.0
function AceComm:Embed(target) end

---@class AceConsole-3.0
local AceConsole = {}

--- Mix the console methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceConsole-3.0
function AceConsole:Embed(target) end

---@class AceHook-3.0
local AceHook = {}

--- Mix the hook methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceHook-3.0
function AceHook:Embed(target) end

---@class AceSerializer-3.0
local AceSerializer = {}

--- Mix the serializer methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceSerializer-3.0
function AceSerializer:Embed(target) end

---@class AceTimer-3.0
local AceTimer = {}

--- Mix the timer methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & AceTimer-3.0
function AceTimer:Embed(target) end

---@class LibSink-2.0
local LibSink = {}

--- Mix the sink methods into `target` and return it.
---@generic T
---@narrows-arg 1
---@param target T
---@return T & LibSink-2.0
function LibSink:Embed(target) end
