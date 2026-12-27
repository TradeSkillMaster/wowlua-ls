---@diagnostic disable: unused-local

-- ═══════════════════════════════════════════════════════════════════════════════
-- Basic: keyof constraint + T[K] return type
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Config
---@field name string
---@field value number
---@field enabled boolean

---@generic T, K: keyof T
---@param obj T
---@param key K
---@return T[K]
local function getField(obj, key)
    return obj[key]
end

---@type Config
local cfg = { name = "test", value = 42, enabled = true }

-- Return type resolves per-field
local n = getField(cfg, "name")
--    ^ hover: (local) n: string
local v = getField(cfg, "value")
--    ^ hover: (local) v: number
local e = getField(cfg, "enabled")
--    ^ hover: (local) e: boolean

-- Invalid key triggers generic-constraint-mismatch
getField(cfg, "bogus")
--             ^ diag: generic-constraint-mismatch

-- Completions offer valid field names
getField(cfg, "")
--             ^ comp: enabled, name, value  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Inherited fields from parent classes
-- ═══════════════════════════════════════════════════════════════════════════════

---@class BaseEntity
---@field id number
---@field created string

---@class UserEntity : BaseEntity
---@field username string
---@field email string

---@type UserEntity
local user = {}

-- Own fields resolve
local uname = getField(user, "username")
--    ^ hover: (local) uname: string

-- Inherited fields resolve
local uid = getField(user, "id")
--    ^ hover: (local) uid: number
local ucreated = getField(user, "created")
--    ^ hover: (local) ucreated: string

-- Invalid key on child class
getField(user, "missing")
--              ^ diag: generic-constraint-mismatch

-- Completions include inherited fields
getField(user, "")
--              ^ comp: created, email, id, username  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Optional fields: T[K] preserves nilability
-- ═══════════════════════════════════════════════════════════════════════════════

---@class OptionalFields
---@field required string
---@field optional? number

---@type OptionalFields
local opt = {}
local req = getField(opt, "required")
--    ^ hover: (local) req: string
local optVal = getField(opt, "optional")
--    ^ hover: (local) optVal: number?

-- ═══════════════════════════════════════════════════════════════════════════════
-- CallMethod pattern: keyof for method dispatch
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Dispatcher
---@field greet fun(self: Dispatcher, name: string): string
---@field reset fun(self: Dispatcher): boolean

---@generic T, K: keyof T
---@param obj T
---@param method K
---@param ... any
local function callMethod(obj, method, ...)
    obj[method](obj, ...)
end

---@type Dispatcher
local d = {}

-- Valid method names pass constraint
callMethod(d, "greet", "world")
callMethod(d, "reset")

-- Invalid method name fails constraint
callMethod(d, "nonexistent")
--             ^ diag: generic-constraint-mismatch

-- Completions for method names
callMethod(d, "")
--             ^ comp: greet, reset  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- CallMethod: T[K] resolves to callable function, return type propagates
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Service
---@field getName fun(self: Service): string
---@field getCount fun(self: Service): number
---@field process fun(self: Service, input: string): boolean

---@generic T, K: keyof T
---@param obj T
---@param method K
---@return T[K]
local function getMethod(obj, method)
    return obj[method]
end

---@type Service
local svc = {}

-- T[K] resolves to the function type
local getFn = getMethod(svc, "getName")
--    ^ hover: (local) function getFn(self: Service)
local procFn = getMethod(svc, "process")
--    ^ hover: (local) function procFn(self: Service, input: string)

-- Calling the resolved function propagates return type
local name = getFn(svc)
--    ^ hover: (local) name: string
local ok = procFn(svc, "hello")
--    ^ hover: (local) ok: boolean

-- ═══════════════════════════════════════════════════════════════════════════════
-- Multiple keyof-constrained generics
-- ═══════════════════════════════════════════════════════════════════════════════

---@class SourceObj
---@field alpha number
---@field beta string

---@class TargetObj
---@field gamma boolean

---@generic S, SK: keyof S, T, TK: keyof T
---@param src S
---@param srcKey SK
---@param dst T
---@param dstKey TK
local function copyField(src, srcKey, dst, dstKey)
    dst[dstKey] = src[srcKey]
end

---@type SourceObj
local src = {}
---@type TargetObj
local dst = {}

-- Valid keys for both
copyField(src, "alpha", dst, "gamma")

-- Invalid source key
copyField(src, "invalid", dst, "gamma")
--              ^ diag: generic-constraint-mismatch

-- Invalid target key
copyField(src, "alpha", dst, "invalid")
--                            ^ diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- T[K] with complex field types
-- ═══════════════════════════════════════════════════════════════════════════════

---@class ComplexFields
---@field callback fun(x: number): string
---@field items string[]
---@field nested Config

---@type ComplexFields
local cplx = {}
local cb = getField(cplx, "callback")
--    ^ hover: (local) function cb(x: number)
local items = getField(cplx, "items")
--    ^ hover: (local) items: string[]
local nested = getField(cplx, "nested")
--    ^ hover: (local) nested: Config

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof on a different generic (not the first parameter)
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Lookup
---@field handlers table
---@field count number

---@generic T, K: keyof T
---@param container T
---@param key K
---@return T[K]
local function lookup(container, key)
    return container[key]
end

---@type Lookup
local reg = {}
local c = lookup(reg, "count")
--    ^ hover: (local) c: number

lookup(reg, "invalid")
--           ^ diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Non-literal keys: graceful degradation
-- ═══════════════════════════════════════════════════════════════════════════════

---@type Config
local cfg2 = {}
-- Variable key — neither the constraint nor the field it names is known at analysis time
local key = "name"
local r = getField(cfg2, key)
--    ^ hover: (local) r: any

-- ═══════════════════════════════════════════════════════════════════════════════
-- Deep inheritance chain (grandparent fields)
-- ═══════════════════════════════════════════════════════════════════════════════

---@class GrandParent
---@field origin string

---@class MiddleClass : GrandParent
---@field level number

---@class LeafClass : MiddleClass
---@field tag boolean

---@type LeafClass
local leaf = {}
local leafOrigin = getField(leaf, "origin")
--    ^ hover: (local) leafOrigin: string
local leafLevel = getField(leaf, "level")
--    ^ hover: (local) leafLevel: number
local leafTag = getField(leaf, "tag")
--    ^ hover: (local) leafTag: boolean

-- Completions include all ancestor fields
getField(leaf, "")
--              ^ comp: level, origin, tag  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Union-typed fields resolve correctly
-- ═══════════════════════════════════════════════════════════════════════════════

---@class UnionFields
---@field status "active" | "inactive"
---@field data number | string

---@type UnionFields
local uf = {}
local status = getField(uf, "status")
--    ^ hover: (local) status: "active" | "inactive"
local data = getField(uf, "data")
--    ^ hover: (local) data: number | string

-- ═══════════════════════════════════════════════════════════════════════════════
-- T[K] return used in further expressions
-- ═══════════════════════════════════════════════════════════════════════════════

---@class MathConfig
---@field multiplier number
---@field offset number
---@field label string

---@type MathConfig
local mc = {}
-- T[K] result feeds into arithmetic
local doubled = getField(mc, "multiplier") * 2
--    ^ hover: (local) doubled: number

-- ═══════════════════════════════════════════════════════════════════════════════
-- Multiple valid calls: same function, different classes
-- ═══════════════════════════════════════════════════════════════════════════════

---@class PointXY
---@field x number
---@field y number

---@class NamedItem
---@field title string
---@field description string

---@type PointXY
local pt = {}
---@type NamedItem
local item = {}

-- Same getField, different T binding per call
local px = getField(pt, "x")
--    ^ hover: (local) px: number
local title = getField(item, "title")
--    ^ hover: (local) title: string

-- Each call validates against its own T
getField(pt, "title")
--            ^ diag: generic-constraint-mismatch
getField(item, "x")
--              ^ diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof on colon-defined methods (function Class:Method) — not just @field
-- ═══════════════════════════════════════════════════════════════════════════════

---@class ColonMethods
local ColonMethods = {}

function ColonMethods:Draw()
end

function ColonMethods:Reset()
end

---@type ColonMethods
local cm = {}

-- Colon-defined method names satisfy the keyof constraint
callMethod(cm, "Draw")
callMethod(cm, "Reset")

-- Invalid method name still fails
callMethod(cm, "Nope")
--              ^ diag: generic-constraint-mismatch

-- Completions offer colon-defined method names
callMethod(cm, "")
--              ^ comp: Draw, Reset  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof string literals tracked as field references
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Receiver
local Receiver = {}

function Receiver:Activate()
end

function Receiver:Deactivate()
end

---@generic T, K: keyof T
---@param obj T
---@param method K
local function invoke(obj, method)
    obj[method](obj)
end

---@type Receiver
local rv = {}

-- Direct method call: refs should include both syntactic and keyof string refs
rv:Activate()
-- ^ refs: 359:19, 376:4, 378:13
invoke(rv, "Activate")
invoke(rv, "Deactivate")

-- Refs on the other method
rv:Deactivate()
-- ^ refs: 362:19, 379:13, 382:4

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof self — receiver class's own fields without naming a separate generic
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Widget
local Widget = {}

function Widget:Show() end
function Widget:Hide() end

---@generic K: keyof self
---@param method K
function Widget:Dispatch(method)
    self[method](self)
end

---@type Widget
local w = {}

-- Own method names satisfy `keyof self`
w:Dispatch("Show")
w:Dispatch("Hide")
-- `Dispatch` itself is also a method of self
w:Dispatch("Dispatch")

-- Invalid method name fails the constraint
w:Dispatch("Nope")
--          ^ diag: generic-constraint-mismatch

-- Completions enumerate self's methods
w:Dispatch("")
--          ^ comp: Dispatch, Hide, Show  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof self — inheritance: receiver's full surface (own + ancestor methods)
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Animal
---@field Eat fun(self: Animal)
---@field Sleep fun(self: Animal)
local Animal = {}

---@generic K: keyof self
---@param method K
function Animal:Do(method)
    self[method](self)
end

---@class Dog : Animal
---@field Bark fun(self: Dog)
local Dog = {}

---@type Dog
local dog = {}

-- Inherited methods from Animal satisfy `keyof self` on Dog receiver
dog:Do("Eat")
dog:Do("Sleep")
-- Own method on Dog also satisfies it
dog:Do("Bark")

-- Invalid method name fails
dog:Do("Fly")
--      ^ diag: generic-constraint-mismatch

-- Completions include inherited and own methods
dog:Do("")
--      ^ comp: Bark, Do, Eat, Sleep  diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof self — string literals tracked as field references for rename
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Switch
local Switch = {}

function Switch:Toggle() end
function Switch:Reset() end

---@generic K: keyof self
---@param method K
function Switch:Run(method)
    self[method](self)
end

---@type Switch
local sw = {}

sw:Toggle()
-- ^ refs: 461:17, 473:4, 475:9
sw:Run("Toggle")

sw:Reset()
-- ^ refs: 462:17, 477:4, 479:9
sw:Run("Reset")

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof self — dot-call syntax does NOT enforce the constraint
-- ═══════════════════════════════════════════════════════════════════════════════
--
-- `keyof self` resolves against the call's receiver, which is only populated
-- for method calls (`:` syntax). Calling the same function with dot syntax has
-- no receiver, so the constraint silently accepts any string. This locks that
-- documented behavior in so a future change can't regress it in either direction.

---@class DotCallTarget
local DotCallTarget = {}

function DotCallTarget:Activate() end

---@generic K: keyof self
---@param method K
function DotCallTarget:Dispatch(method)
    self[method](self)
end

---@type DotCallTarget
local dct = {}

-- Sanity: `:` syntax DOES enforce the constraint.
dct:Dispatch("Nope")
--           ^ diag: generic-constraint-mismatch

-- Dot syntax does NOT enforce — no diagnostic (exhaustive checking verifies this).
DotCallTarget.Dispatch(dct, "Nope")

-- ═══════════════════════════════════════════════════════════════════════════════
-- keyof self on a non-method function is malformed
-- ═══════════════════════════════════════════════════════════════════════════════
--
-- `keyof self` needs a class receiver to resolve against. On a plain function
-- with no class owner, the constraint can never bind, so flag it at the
-- annotation site instead of silently accepting any string at call time.

---@generic K: keyof self
---@param self table
---@param name K
local function looseDispatch(self, name)
--             ^ diag: malformed-annotation
    self[name](self)
end

-- Suppress the unused-local hint for the bad-annotation example.
local _ = looseDispatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- T[K] inside another type
-- ═══════════════════════════════════════════════════════════════════════════════

---@class Rows<T>
local Rows = {}

---@generic K: keyof T
---@param column K
---@return T[K]? first
---@return T[K][] all
function Rows:Column(column) return nil, {} end

---@generic K: keyof T
---@param column K
---@return fun(): number, T[K]
function Rows:Values(column) return function() return 1, nil end end

---@generic K: keyof T
---@param column K
---@param value T[K]
---@param callback? fun(value: T[K])
function Rows:Where(column, value, callback) return self, column, value, callback end

---@type Rows<Config>
local rows = {}
local firstValue, allValues = rows:Column("value")
--    ^ hover: (local) firstValue: number?
_ = allValues
--  ^ hover: (local) allValues: number[]
for _, v2 in rows:Values("value") do
    _ = v2
    --  ^ hover: (local) v2: number
end
rows:Where("value", 5, function(value) _ = value end)
--                              ^ hover: (param) value: number
rows:Where("value", "five")
--                  ^ diag: type-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Variadic keys: `@param ... K` gives `...T[K]` one value per key
-- ═══════════════════════════════════════════════════════════════════════════════

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Rows:Get(...) return ... end

local g1, g2, g3 = rows:Get("value", "name")
--    ^ hover: (local) g1: number
_ = g2
--  ^ hover: (local) g2: string
_ = g3
--  ^ hover: (local) g3: nil
local g4 = rows:Get("value", "name")
--    ^ hover: (local) g4: number
_ = rows:Get()
rows:Get("value", "bogus", "name", "")
--                 ^ diag: generic-constraint-mismatch
--                                  ^ comp: enabled, name, value  diag: generic-constraint-mismatch

-- A key only known to be one of several gives either's type, one not known `any`
---@type "name"|"enabled"
local either = "name"
local v3, v4, v5 = rows:Get(either, key, "value")
--    ^ hover: (local) v3: string | boolean
_ = v4
--  ^ hover: (local) v4: any
_ = v5
--  ^ hover: (local) v5: number

-- The last argument may pass on more keys, or none
---@param ... string
local function forward(...)
    local f1, f2, f3 = rows:Get("value", ...)
    --    ^ hover: (local) f1: number
    _ = f2
    --  ^ hover: (local) f2: any
    _ = f3
    --  ^ hover: (local) f3: any
end
forward()

-- A named parameter may take the first key
---@generic K: keyof T
---@param column K
---@param ... K
---@return T[K], ...T[K]
function Rows:GetSome(column, ...) return column, ... end
local s1, s2, s3 = rows:GetSome("value", "name", "enabled")
--    ^ hover: (local) s1: number
_ = s2
--  ^ hover: (local) s2: string
_ = s3
--  ^ hover: (local) s3: boolean

-- Returns that aren't one per key: `K` is any of the keys passed, or the only one
---@generic K: keyof T
---@param ... K
---@return T[K]
function Rows:GetAny(...) return (...) end
local a1 = rows:GetAny("value", "name")
--    ^ hover: (local) a1: number | string
---@generic K: keyof T
---@param column K
---@return ...T[K]
function Rows:GetAll(column) return column end
local b1, b2 = rows:GetAll("value")
--    ^ hover: (local) b1: number
_ = b2
--  ^ hover: (local) b2: number

-- One value per key in one of the cases a call returns
---@generic K: keyof T
---@param ... K
---@return (true, ...T[K]) | (false, string)
function Rows:TryGet(...) return true, ... end
local ok2, c1, c2, c3 = rows:TryGet("value", "enabled")
if ok2 then
    _ = c1
    --  ^ hover: (local) c1: number
    _ = c2
    --  ^ hover: (local) c2: boolean
    _ = c3
    --  ^ hover: (local) c3: nil
else
    _ = c1
    --  ^ hover: (local) c1: string
end

-- An unannotated function returning them all
local function both() return rows:Get("value", "name") end
local e1, e2 = both()
--    ^ hover: (local) e1: number
_ = e2
--  ^ hover: (local) e2: string

-- Fields only the class's code writes
---@class Holder
local Holder = {}
function Holder:Init()
    self.part = {}
    self.part.size = 5
    self.part.label = "x"
end
---@generic T, K: keyof T
---@param obj T
---@param ... K
---@return ...T[K]
local function pick(obj, ...) return obj, ... end
function Holder:Use()
    local size, label = pick(self.part, "size", "label")
    --    ^ hover: (local) size: number
    _ = label
    --  ^ hover: (local) label: string
    _ = getField(self.part, "size")
    local lone = getField(self.part, "label")
    --    ^ hover: (local) lone: string
end

-- Each key is a reference to the field or method it names
---@class Handlers
local Handlers = {}
function Handlers:OnShow() end
function Handlers:OnHide() end
---@generic K: keyof self
---@param ... K
function Handlers:Run(...) return ... end
Handlers:OnHide()
--       ^ refs: 694:19, 698:10, 700:25
Handlers:Run("OnShow", "OnHide", "OnClose")
--                                ^ diag: generic-constraint-mismatch

-- ═══════════════════════════════════════════════════════════════════════════════
-- Variadic keys: optional first key, tuple-union cases, fields as a read types them
-- ═══════════════════════════════════════════════════════════════════════════════

-- An optional named parameter takes the first key too
---@generic K: keyof T
---@param column? K
---@param ... K
---@return ...T[K]
function Rows:GetOptional(column, ...) return column, ... end
local o1, o2, o3 = rows:GetOptional("value", "name")
--    ^ hover: (local) o1: number
_ = o2
--  ^ hover: (local) o2: string
_ = o3
--  ^ hover: (local) o3: nil
rows:GetOptional("bogus", "name")
--                ^ diag: generic-constraint-mismatch

-- Before the check, a slot is what each case gives there
local ok3, h1, h2, h3 = rows:TryGet("value", "enabled")
_ = h1
--  ^ hover: (local) h1: number | string
_ = h2
--  ^ hover: (local) h2: boolean?
_ = h3
--  ^ hover: (local) h3: nil
local ok4, noKeys = rows:TryGet()
_ = noKeys
--  ^ hover: (local) noKeys: string?

-- The other case may be the longer one
---@generic K: keyof T
---@param ... K
---@return (true, ...T[K]) | (false, string, number)
function Rows:TryLong(...) return true, ... end
local ok5, i1, i2, i3 = rows:TryLong("value", "enabled", "name")
_ = i1
--  ^ hover: (local) i1: number | string
_ = i2
--  ^ hover: (local) i2: number | boolean
_ = i3
--  ^ hover: (local) i3: string?
if ok5 then
    _ = i1
    --  ^ hover: (local) i1: number
    _ = i2
    --  ^ hover: (local) i2: boolean
    _ = i3
    --  ^ hover: (local) i3: string
else
    _ = i2
    --  ^ hover: (local) i2: number
    _ = i3
    --  ^ hover: (local) i3: nil
end

-- A fixed return taking a key first, and a slot past the last key
---@generic K: keyof T
---@param ... K
---@return (true, T[K], ...T[K]) | (false, string, number)
function Rows:TryFixed(...) return true, ... end
local ok6, j1, j2 = rows:TryFixed("enabled")
_ = j1
--  ^ hover: (local) j1: string | boolean
_ = j2
--  ^ hover: (local) j2: number?
if ok6 then
    _ = j1
    --  ^ hover: (local) j1: boolean
    _ = j2
    --  ^ hover: (local) j2: nil
end

-- Likewise for a plain variadic case
---@return (true, ...number) | (false, string, string)
local function tryNumbers() return false, "", "" end
local ok7, l1, l2, l3 = tryNumbers()
_ = l2
--  ^ hover: (local) l2: number | string
_ = l3
--  ^ hover: (local) l3: number?

-- One list per key
---@generic K: keyof T
---@param ... K
---@return ...T[K][]
function Rows:Lists(...) return ... end
local names, values, noList = rows:Lists("name", "value")
--    ^ hover: (local) names: string[]
_ = values
--  ^ hover: (local) values: number[]
_ = noList
--  ^ hover: (local) noList: nil

-- An unannotated function returning the call's values keeps the cases
local function tryBoth() return rows:TryGet("value", "name") end
local ok8, m1, m2, m3 = tryBoth()
if ok8 then
    _ = m1
    --  ^ hover: (local) m1: number
    _ = m2
    --  ^ hover: (local) m2: string
    _ = m3
    --  ^ hover: (local) m3: nil
end

-- A field written more than once is what any of the writes gives it
local state = { unit = nil, level = 1 }
state.unit = "player"
local readUnit, unit, level = state.unit, pick(state, "unit", "level")
--    ^ hover: (local) readUnit: string
_ = unit
--  ^ hover: (local) unit: string
_ = level
--  ^ hover: (local) level: number

-- Fields the deferred writes add, whatever the order of the keys or what the
-- others are set to, in a returned function and a class's type argument
---@generic T
---@param value T
---@return T
local function identity(value) return value end
---@generic T, K: keyof T
---@param obj T
---@param ... K
---@return fun(): ...T[K]
local function iterate(obj, ...) return function() return obj end end
---@generic T, K: keyof T
---@param obj T
---@param field K
---@return Rows<{ inner: T[K] }>
local function boxed(obj, field) return obj end
---@generic T, K: keyof T
---@param obj T
---@param ... K
---@return (true, ...T[K]) | (false, number)
local function tryPick(obj, ...) return true, obj, ... end
---@class LateFields
local LateFields = {}
function LateFields:Init()
    self.part = { size = identity(5) }
    self.part.label = "x"
end
function LateFields:Use()
    local forwards = iterate(self.part, "label", "size")
    --    ^ hover: (local) function forwards()\n  -> string, number
    local backwards = iterate(self.part, "size", "label")
    --    ^ hover: (local) function backwards()\n  -> number, string
    local inner = boxed(self.part, "label"):Get("inner")
    --    ^ hover: (local) inner: string
    local ok9, late = tryPick(self.part, "label")
    _ = late
    --  ^ hover: (local) late: string | number
    if ok9 then
        _ = late
        --  ^ hover: (local) late: string
    end
end

-- A written-out key may be an alias with type parameters
---@alias NameOr<X> "name"|X
---@generic T
---@param obj T
---@return T[NameOr<"value">]
local function nameOrValue(obj) return obj end
local nv = nameOrValue(cfg)
--    ^ hover: (local) nv: string | number

-- A key passed to a call assigned to several variables is one reference
---@class Columns
---@field first number
---@field second string
---@type Rows<Columns>
local columns = {}
local p1, p2, p3 = columns:Get("first", "second", "first")
---@type Columns
local columnsRow
_ = columnsRow.first
--             ^ refs: 874:11, 878:33, 878:52, 881:16

-- An intersection's keys are those of all its members; with one whose keys aren't
-- known, any key goes.
---@class Extras
---@field note string

---@type Rows<Config & Extras>
local merged = {}
local mValue, mNote = merged:Get("value", "note")
--    ^ hover: (local) mValue: number
--            ^ hover: (local) mNote: string
merged:Get("bogus")
--         ^ diag: generic-constraint-mismatch
merged:Get("")
--          ^ comp: enabled, name, note, value  diag: generic-constraint-mismatch
---@type Rows<Config & table>
local openRows = {}
openRows:Get("value", "bogus")
---@type Extras
local extras
_ = extras.note
--         ^ refs: 887:11, 891:44, 903:12

-- A dictionary's keys are those of its key type, beside the named fields.
---@class Counters : table<string, number>
---@field total number

---@type Rows<Counters>
local counters = {}
counters:Get("anything")
---@type Rows<Config & table<string, number>>
local mixedKeys = {}
local mxValue, mxAny = mixedKeys:Get("value", "anything")
--    ^ hover: (local) mxValue: number
--             ^ hover: (local) mxAny: number
---@type Rows<Config & number[]>
local listed = {}
listed:Get("bogus")
--         ^ diag: generic-constraint-mismatch

---@class KeyChecker<T>
local KeyChecker = {}
---@param field keyof T
function KeyChecker:Has(field) end
---@type KeyChecker<Counters>
local counterKeys
counterKeys:Has("anything")
---@type KeyChecker<Extras & table<string, number>>
local extraKeys
extraKeys:Has("anything")
---@type KeyChecker<Extras & number[]>
local listKeys
listKeys:Has(1)
listKeys:Has("bogus")
--           ^ diag: type-mismatch

-- A table filled by key, whose key type comes from the writes.
local handlers = {}
---@param event string
local function addHandler(event)
    handlers[event] = function() return event end
end
---@generic T
---@param target T
---@param method keyof T | function
local function registerHandler(target, method) end
registerHandler(handlers, "OnFoo")
---@generic A, B
---@param a A
---@param b B
---@return A & B
local function mixed(a, b) return a end
registerHandler(mixed(extras, handlers), "OnFoo")
registerHandler(mixed(extras, {}), "OnFoo")
--                                 ^ diag: type-mismatch
