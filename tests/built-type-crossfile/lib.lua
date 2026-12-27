---@diagnostic disable: create-global, unused-local, missing-return
-- A schema builder whose `@built-name` types `user.lua` names in its annotations.

---@class Schema
Schema = {}

---@param name string
---@built-name 1
---@return Schema
function Schema.New(name) return Schema end

---@param name string
---@builds-field 1 string
---@return self
function Schema:AddString(name) return self end

---@return built
function Schema:Commit() return {} end

---@class Rows<T>
Rows = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Rows:Get(...) end

---@return Rows<built>
function Schema:CommitRows() end

---@param func fun()
function OnLoad(func) func() end

---@param value any
function Keep(value) end

-- ── Two builders whose functions share a name ───────────────────────

Builders = {}

---@class RowSchema
Builders.RowSchema = {}

---@param name string
---@built-name 1
---@return RowSchema
function Builders.RowSchema.Define(name) return Builders.RowSchema end

---@param name string
---@builds-field 1 string
---@return RowSchema
function Builders.RowSchema:AddText(name) return self end

---@return built
function Builders.RowSchema:Finish() return {} end

---@class SettingsSchema
Builders.SettingsSchema = {}

---@param name string
---@built-name 1
---@return SettingsSchema
function Builders.SettingsSchema.Define(name) return Builders.SettingsSchema end

---@param name string
---@builds-field 1 boolean
---@return SettingsSchema
function Builders.SettingsSchema:AddToggle(name) return self end

---@return built
function Builders.SettingsSchema:Finish() return {} end

-- ── Factories with a `@built-name` of their own ─────────────────────

---@class Factory
Factory = {}

---@param name string
---@built-name 1
---@return Schema
function Factory.Make(name) return Schema.New(name) end

---@param name string
---@built-name 1
---@return Schema
function MakeSchema(name) return Schema.New(name) end

---@param label string
---@return Factory
function Factory.Labeled(label) return Factory end

-- ── Fields typed by the call's arguments ────────────────────────────

---@class Map<K, V>
Map = {}

---@generic V
---@param name string
---@param map Map<any, V>
---@builds-field 1 V
---@return self
function Schema:AddMapped(name, map) return self end

---@generic V
---@param name string
---@param map Map<any, V>
---@builds-field 1 V?
---@return self
function Schema:AddOptionalMapped(name, map) return self end

---@generic V
---@param name string
---@param map Map<any, V>
---@builds-field 1 V!
---@return self
function Schema:AddDeferredMapped(name, map) return self end

---@generic V
---@param name string
---@param map Map<any, V>
---@builds-field 1 V[]
---@return self
function Schema:AddMappedList(name, map) return self end

---@generic T
---@param name string
---@param class T|`T`
---@builds-field 1 T
---@return self
function Schema:AddObject(name, class) return self end

---@class Gem
---@field id number
Gem = {}

---@return Map<string, number>
function GetMap() return Map end

---@return Map<string, Gem>
function GetGemMap() return Map end

-- ── Not the schema's: functions sharing the name of its own ─────────

---@class Timer
Timer = {}

---@param name string
---@return Timer
function Timer.New(name) return Timer end

---@return Timer
function Timer:Start() return self end

---@class Pool
Pool = {}

---@param name string
---@return Pool
function Pool.New(name) return Pool end

---@return Pool
function Pool:Commit() return self end

-- ── Builders of builders ────────────────────────────────────────────

---@param name string
---@builds-field 1 number
---@return self
function Schema:AddNumber(name) return self end

---@param name string
---@built-name 1
---@built-extends
---@return self
function Schema:Extend(name) return self end

-- A builder inheriting the methods that add fields.
---@class SubSchema : Schema
SubSchema = {}

---@param name string
---@built-name 1
---@return SubSchema
function SubSchema.Start(name) return SubSchema end

---@param name string
---@builds-field 1 boolean
---@return self
function SubSchema:AddFlag(name) return self end

-- Overlays a type `defs.lua` builds.
---@class LibOverlaidRow
---@field own string
---@field extra boolean

-- A builder `defs.lua` extends.
SharedBuilder = Schema.New("SharedRow"):AddString("shared")
