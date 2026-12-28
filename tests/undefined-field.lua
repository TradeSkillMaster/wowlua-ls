-- Test: undefined-field diagnostic (requires stubs)
local function _consume(...) end

---@class TestFieldObj
---@field name string
---@field health number

---@type TestFieldObj
local obj = {}

-- Should NOT warn: field exists
_consume(obj.name)

_consume(obj.health)

-- Should warn: field doesn't exist on @class
_consume(obj.nonexistent)
--           ^ diag: undefined-field

-- Should NOT warn: suppressed
---@diagnostic disable-next-line: undefined-field
_consume(obj.fake)

-- Regression: undefined-field inside a function return should not produce duplicate diagnostics
-- (the fixpoint resolve loop used to emit the diagnostic once per iteration)
local function getGhost()
    return obj.ghost
    --         ^ diag: undefined-field
end
local _g = getGhost()

-- Regression: field exists but type is unresolved — should NOT trigger undefined-field
---@class UntypedFieldClass
---@field known string
local UntypedFieldClass = {}

function UntypedFieldClass:init(val)
    self.dynamic = val
    -- ^ diag: inject-field
end

function UntypedFieldClass:getDynamic()
    return self.dynamic
end

-- Field initially nil, reassigned to a typed value (extra_exprs path)
-- Tests that resolve_field_type handles nil primary + extra_exprs for hover/queries
---@class FieldReassignHost
---@field db TestFieldObj
local host = {}
---@diagnostic disable-next-line: field-type-mismatch
host.db = nil
---@diagnostic disable-next-line: duplicate-set-field
host.db = obj

-- Hover on intermediate field should resolve via @field annotation
local dbName = host.db.name
--                     ^ hover: (field) name: string  diag: unused-local

-- Without @field: extra_exprs resolves reassigned field past initial nil
---@class FieldReassignBare
local bare = {}
bare.ref = nil
---@diagnostic disable-next-line: duplicate-set-field
bare.ref = obj

local bareName = bare.ref.name
--                        ^ hover: (field) name: string  diag: unused-local

-- Regression: optional field name with ? suffix should be accessible without ?
---@class OptionalFieldParent
---@field bagID? number
---@field slotIndex? number

---@class OptionalFieldChild : OptionalFieldParent

---@param loc OptionalFieldChild
local function testOptionalField(loc)
    local b = loc.bagID
    --            ^ hover: (field) bagID: number?  diag: unused-local
    local s = loc.slotIndex
    --            ^ hover: (field) slotIndex: number?  diag: unused-local
end
_consume(testOptionalField)

-- Regression: @field with trailing description (e.g. "Default = 0") should not
-- treat the description as part of the type name.
---@class FieldWithDescription
---@field price number Default = 0
---@field label string The display label

---@type FieldWithDescription
local fwd = {}
_consume(fwd.price)
--           ^ hover: (field) price: number
_consume(fwd.label)
--           ^ hover: (field) label: string

-- Regression: @field with alias type should not be silently dropped.
---@alias myID integer
---@class FieldWithAlias
---@field icon myID

---@type FieldWithAlias
local fwa = {}
_consume(fwa.icon)
--           ^ hover: (field) icon: number

-- Deep chain field injection: self.sub.field = expr should suppress undefined-field
---@class DeepInjectTarget
---@field width number

---@class DeepInjectHost
---@field sub DeepInjectTarget
local deepHost = {} ---@type DeepInjectHost

deepHost.sub.extra = 42
local _de = deepHost.sub.extra
--                       ^ hover: (field) extra: number

-- Runtime field assignment on non-self class-typed local should track the field
---@class NonSelfFieldClass
---@field name string
local nsfc = {} ---@type NonSelfFieldClass

nsfc.runtime = 42
--   ^ diag: inject-field

local r = nsfc.runtime
--             ^ hover: (field) runtime: number  diag: unused-local

-- Same pattern with a function return
---@return NonSelfFieldClass
---@diagnostic disable-next-line: return-mismatch
local function makeNsfc() return {} end

local obj2 = makeNsfc()
obj2.extra = "hello"
--   ^ diag: inject-field

local e = obj2.extra
--             ^ hover: (field) extra: string  diag: unused-local

-- Regression: deep chain injection through nil-initialized field reassigned later.
-- private.tooltip starts nil, gets reassigned to a class table, then a field is
-- injected via deep chain: private.tooltip.extra = val.  The intermediate resolution
-- must skip the nil initializer and use the reassigned type.
---@class DeepNilReassignTarget
---@field name string
local DeepNilReassignTarget = {}

local container = { target = nil }
---@type DeepNilReassignTarget
container.target = DeepNilReassignTarget

container.target.injected = 42
local _dri = container.target.injected
--                            ^ hover: (field) injected: number

-- Regression: nil-guard narrowing before dot-syntax function definition
-- should NOT produce undefined-field on the function name
---@class NilGuardFuncDef
---@field name string
local ngLib = {}

if not ngLib then return end

function ngLib.ShouldLoadData(arg)
--              ^ hover: (field) function NilGuardFuncDef.ShouldLoadData(arg)
    return true
end

-- ═══════════════════════════════════════════════════════════
-- @class (partial) modifier: parsed but ignored (no diagnostic suppression)
-- ═══════════════════════════════════════════════════════════

---@class (partial) PartialClass
---@field name string
local pp = {} ---@type PartialClass

-- Declared @field should still resolve
_consume(pp.name)
--           ^ hover: (field) name: string

-- (partial) is parse-only — undeclared field access still warns
_consume(pp.dynamicStuff)
--           ^ diag: undefined-field

-- @class (exact) is also parse-only (same as default)
---@class (exact) ExactWidget
---@field id number
local ew = {} ---@type ExactWidget
_consume(ew.id)
--           ^ hover: (field) id: number
_consume(ew.missing)
--           ^ diag: undefined-field

-- ═══════════════════════════════════════════════════════════
-- Regression: @class on dotted field assignment
-- Methods defined on the dotted table should be associated
-- with the class, not a disconnected table literal.
-- ═══════════════════════════════════════════════════════════

-- 2-level chain: t.field = {}
local _ns2 = {}

---@class DotMixin2
_ns2.mixin = {}

function _ns2.mixin:GetValue()
    return 42
end

---@type DotMixin2
local dm2 = {}
dm2:GetValue()
--   ^ hover: (method) function DotMixin2:GetValue()

-- 3-level chain: t.sub.field = {}
local _ns3 = {}
_ns3.sub = {}

---@class DotMixin3
_ns3.sub.mixin = {}

function _ns3.sub.mixin:OnLoad()
    self.ready = true
end

---@type DotMixin3
local dm3 = {}
dm3:OnLoad()
--   ^ hover: (method) function DotMixin3:OnLoad()

-- Nonexistent field on dotted-chain class should still warn
_consume(dm3.fake)
--           ^ diag: undefined-field

-- Regression: union whose member is an intersection (mixin pattern, e.g. an
-- Ace3 `Embed` return typed `(Frame & Template) | AceEvent-3.0`). The
-- undefined-field check must descend into the intersection union-member so the
-- target's own fields aren't masked by the mixed-in library class. Previously
-- the intersection member was dropped, leaving only the mixin class, which
-- spuriously flagged every field on the target.
---@class MixinTargetA
---@field targetA number

---@class MixinTemplateB
---@field templateB string

---@class MixinLibC
---@field libMethod fun()

-- & binds tighter than |, so this is (MixinTargetA & MixinTemplateB) | MixinLibC
---@type MixinTargetA & MixinTemplateB | MixinLibC
local embedded = nil

_consume(embedded.targetA)
_consume(embedded.templateB)
_consume(embedded.libMethod)
_consume(embedded.missing)
--                ^ diag: undefined-field

-- Same thing with explicit parens to guard against parser precedence regressions
---@type (MixinTargetA & MixinTemplateB) | MixinLibC
local embedded2 = nil

_consume(embedded2.targetA)
_consume(embedded2.templateB)
_consume(embedded2.libMethod)
_consume(embedded2.missing)
--                 ^ diag: undefined-field

-- Opaque alias inside a union: the underlying table's fields should be reachable
---@alias (opaque) OpaqueWidget MixinTargetA
---@type OpaqueWidget | MixinLibC
local opaqueUnion = nil

_consume(opaqueUnion.targetA)
_consume(opaqueUnion.libMethod)
_consume(opaqueUnion.missing)
--                   ^ diag: undefined-field

-- A top-level intersection a variable's own annotation declares is checked
-- against all of its members, like a class: `---@type`, `---@param`, and an
-- `--[[@as]]` initializer, also once narrowed or read from a closure.
---@type MixinTargetA & {extra: boolean}
local declaredIsect = nil

_consume(declaredIsect.targetA)
_consume(declaredIsect.extra)
_consume(declaredIsect.missing)
--                     ^ diag: undefined-field
local function readDeclaredIsect()
    _consume(declaredIsect.missingInClosure)
    --                     ^ diag: undefined-field
end
_consume(readDeclaredIsect)

---@param p MixinTargetA & MixinTemplateB
---@param q? MixinTargetA & MixinTemplateB
local function useDeclaredIsect(p, q)
    _consume(p.templateB)
    p:MissingMethod()
    --^ diag: undefined-field
    if q then
        _consume(q.targetA)
        _consume(q.missing)
        --         ^ diag: undefined-field
    end
    -- A write of an undeclared member lands on the first class, as through a
    -- receiver of that class alone, so reading it back is not undefined.
    p.written = 1
    --^ diag: inject-field
    _consume(p.written)
end
_consume(useDeclaredIsect)

local castIsect = embedded --[[@as MixinTargetA & MixinLibC]]
_consume(castIsect.libMethod)
_consume(castIsect.missing)
--                 ^ diag: undefined-field

-- An intersection a call infers stays unchecked, like a templated
-- `CreateFrame` frame, which commonly gets members at runtime this file can't
-- see. So does a declared one with a member that can hold any field.
---@generic T, M
---@param target T
---@param mixin M
---@return T & M
local function combine(target, mixin) return target end

---@type MixinTargetA
local mixTarget = nil
---@type MixinLibC
local mixLib = nil
local inferredIsect = combine(mixTarget, mixLib)
--    ^ hover: (local) inferredIsect: MixinTargetA & MixinLibC
_consume(inferredIsect.notChecked)

-- A member defined through an inferred one stays off the file's class, which
-- every other value of that class shares.
local derivedIsect = combine({}, mixTarget)
function derivedIsect:DerivedOnly() end
_consume(mixTarget.DerivedOnly)
--                 ^ diag: undefined-field

-- A variable declared an intersection but reassigned one a call infers holds
-- the inferred one: its reads stay unchecked and its members stay off the class.
local reassignedIsect = embedded --[[@as MixinTargetA & MixinLibC]]
reassignedIsect = combine({}, mixTarget)
_consume(reassignedIsect.notChecked)
function reassignedIsect:ReassignedOnly() end
_consume(mixTarget.ReassignedOnly)
--                 ^ diag: undefined-field

---@param isectParam? MixinTargetA & MixinTemplateB
local function reassignDeclaredParam(isectParam)
    isectParam = combine(mixTarget, mixLib)
    _consume(isectParam.notChecked)
end
_consume(reassignDeclaredParam)

---@type MixinTargetA & table<string, number>
local mapIsect = nil
_consume(mapIsect.anyKey)
---@type any & MixinTargetA
local anyIsect = nil
_consume(anyIsect.anything)
-- ... including inside a union.
---@type (any & MixinTargetA) | MixinLibC
local anyIsectUnion = nil
_consume(anyIsectUnion.anything)

-- A `{field: type}` shape written in an annotation lists all of its fields, as a
-- @class does.
---@type {test: boolean}
local shaped = {test = true}
_consume(shaped.test)
_consume(shaped.nonexisting)
--              ^ diag: undefined-field

---@param opts {name: string, size?: number}
local function useOpts(opts)
    _consume(opts.name, opts.size)
    _consume(opts.color)
    --            ^ diag: undefined-field
    _consume(opts.fallback or 1)
end
useOpts({name = "x"})

---@return {x: number}
local function makePoint() return {x = 1} end
local point = makePoint()
_consume(point.y)
--             ^ diag: undefined-field

-- An index entry takes any key of its type.
---@type {name: string, [string]: any}
local openShape = {name = "x"}
_consume(openShape.other)

-- A table the scan typed from a constructor isn't declared: other code may add
-- to it.
---@class CtorShapeHolder
local CtorShapeHolder = { opts = { a = 1 } }
_consume(CtorShapeHolder.opts.b)

-- ═══════════════════════════════════════════════════════════
-- Closed-record (module-private table) undefined-field.
-- A `local X = {}` whose fields are all statically assigned
-- in-file is a closed contract: reading an unassigned field is
-- a typo, even without a @class annotation. (The reported bug:
-- `private.Typo()` produced no diagnostic.)
-- ═══════════════════════════════════════════════════════════

local closedRec = {}
closedRec.alpha = 1
function closedRec.Beta()
    return closedRec.alpha
end

-- Known field / method: no diagnostic
_consume(closedRec.alpha)
_consume(closedRec.Beta)

-- Typo on a field and on a method name: both flagged
_consume(closedRec.alfa)
--                 ^ diag: undefined-field
_consume(closedRec.Bet)
--                 ^ diag: undefined-field

-- Escape via a bare reference (passed as a value): the field set is open
-- because callees can add fields, so unknown-field reads are NOT flagged.
local escapeRec = {}
escapeRec.known = 1
_consume(escapeRec)
_consume(escapeRec.maybeAddedByCallee)

-- Dynamic bracket write (`rec[k] = v`) opens the field set: NOT flagged.
local mapRec = {}
mapRec.fixed = 1
local function fillMap(k, v)
    mapRec[k] = v
end
_consume(fillMap)
_consume(mapRec.dynamicKey)

-- Reassigned variable (more than one definition) is not a pure record: the
-- field set may differ per assignment, so unknown reads are NOT flagged.
local reassigned = {}
reassigned.first = 1
reassigned = { second = 2 }
_consume(reassigned.neither)

-- A parameter typed only by usage is not a constructor-backed local: its record
-- is back-inferred from accesses and incomplete, so reads are NOT flagged.
local function usesParam(p)
    p.writeField = 1
    return p.readOnlyField
end
_consume(usesParam)

-- Inline constructor fields (`local t = {a = 1, b = 2}`): the field set is
-- still statically known even when fields come from the constructor itself.
local inlineRec = { x = 1, y = 2 }
function inlineRec.sum()
    return inlineRec.x + inlineRec.y
end

-- Known field / method: no diagnostic
_consume(inlineRec.x)
_consume(inlineRec.y)
_consume(inlineRec.sum)

-- Typo on a field: flagged
_consume(inlineRec.z)
--                 ^ diag: undefined-field

-- A string-literal bracket write (`t["k"] = v`) is the field write `t.k = v`:
-- the key becomes a known field and the record stays closed.
local bracketRec = { first = 1 }
bracketRec["second"] = 2
_consume(bracketRec.second)
--                  ^ hover: (field) second: number
_consume(bracketRec.thrid)
--                  ^ diag: undefined-field

-- Also when the receiver's table is only known after type resolution.
---@class BracketLateRec
local BracketLateRec = {}
_consume(BracketLateRec)

---@type fun(): BracketLateRec
local getBracketLateRec
local lateRec = getBracketLateRec()
lateRec["added"] = 1
_consume(lateRec.added)
--               ^ hover: (field) added: number

-- On a map the key is an entry typed by the map's value type, not a field (it
-- is not injected into a dictionary class), whether the map is known at the
-- write or only after type resolution. A key naming a declared field still
-- writes that field.
---@type table<string, TestFieldObj>
local objMap = {}
objMap["one"] = { name = "a", health = 1 }
local _entry = objMap.one
--    ^ hover: (local) _entry: TestFieldObj

---@class BracketMapHolder
---@field map table<string, TestFieldObj>

---@type fun(): BracketMapHolder
local getBracketMapHolder
local mapHolder = getBracketMapHolder()
mapHolder.map["one"] = { name = "a", health = 1 }
_consume(mapHolder.map.one)
--                     ^ comp: none

---@class BracketDict : table<string, number>
---@field size number
local BracketDict = {}
function BracketDict:Put()
    self["entry"] = 1
    self["size"] = "x"
    --             ^ diag: field-type-mismatch
end

---@type fun(): BracketDict
local getBracketDict
local lateDict = getBracketDict()
lateDict["entry"] = 1
-- A string-keyed class has an entry for every name; a number-keyed one doesn't.
_consume(lateDict.anyKey)

---@class NumberKeyedDict : table<number, string>
---@field size number

---@type NumberKeyedDict
local numberKeyed = {}
_consume(numberKeyed.anyKey)
--                   ^ diag: undefined-field

-- ═══════════════════════════════════════════════════════════
-- Membership-test suppression: a field read used as a defensive
-- existence check ("does this field exist?") — and the access it
-- guards — must NOT be flagged undefined-field. Optional and
-- version-specific WoW API is probed exactly this way.
-- ═══════════════════════════════════════════════════════════

---@class GuardInner
---@field real number

---@class GuardHost
---@field known number
---@field cfg GuardInner
local gh = {} ---@type GuardHost

-- `obj.Method and obj:Method()` — the probe read and the guarded call.
_consume(gh.Maybe and gh:Maybe())

-- `obj.field and obj.field.sub` — the and-RHS re-read of the guarded path.
_consume(gh.handle and gh.handle.value)

-- `if obj.Field then ... obj:Field ... end` — condition + guarded body.
if gh.Setup then
    gh:Setup()
end

-- `or` fallback idiom: every operand is an optional read.
local _f = gh.customField or gh.fallbackField

-- `not X or X.y` — the or-after-not guard.
local _n = not gh.cache or gh.cache.ready

-- A multi-level condition probes every level it dereferences.
if gh.opt.deep.flag then
    _consume(gh.opt.deep.flag)
end

-- `~= nil` existence probe (condition + guarded body re-read).
if gh.handler ~= nil then
    gh.handler()
end

-- The *value* form of an existence check is suppressed exactly like the `if`
-- form (`local has = x.f ~= nil` is the same probe as `if x.f ~= nil then`).
local _has = gh.probed ~= nil
local _eq = gh.compared == nil

-- Chained `field and field.M and field:M()` (the `parent:GetNodeID` idiom).
_consume(gh.region and gh.region.Probe and gh.region:Probe())

-- NEGATIVE: a genuine typo outside any membership position still warns.
_consume(gh.realTypo)
--          ^ diag: undefined-field

-- NEGATIVE: a guard on one field does not suppress a *different* undefined
-- field accessed in the guarded body (the guard path is matched exactly).
if gh.present then
    _consume(gh.absent)
    --          ^ diag: undefined-field
end

-- NEGATIVE: the guard proves `gh.cfg` exists, but a *deeper* unknown field on
-- the now-known value is a real typo and is still checked.
if gh.cfg then
    _consume(gh.cfg.deepTypo)
    --              ^ diag: undefined-field
end

-- NEGATIVE: a method *call* in a condition (no `obj.M and` field guard) is not
-- a membership read — a missing method would error — so it still warns.
if gh:DoMissing() then
--     ^ diag: undefined-field
    _consume(1)
end

-- NEGATIVE: membership suppression does NOT apply to closed module-private
-- records. Their field set is fully known and cannot grow at runtime, so an
-- unknown field is a typo even when probed in a condition or compared with
-- `~=`/`==` (unlike an optional field on a @class).
local cfgRec = { enabled = true }
function cfgRec.use()
    return cfgRec.enabled
end

if cfgRec.enbaled then
    --        ^ diag: undefined-field
    _consume(1)
end

local _ce = cfgRec.missingField ~= nil
--                 ^ diag: undefined-field

-- Classes declared one above the other: the table below them is the last one's.
---@class StackedFirst
---@field a number
---@class StackedSecond
---@field b number
local StackedTable = { b = 1, extra = 2 }

---@param first StackedFirst
---@param second StackedSecond
local function readStacked(first, second)
    _consume(first.extra, StackedTable)
    --             ^ diag: undefined-field
    _consume(second.extra)
    --              ^ hover: (field) extra: number
end
readStacked({ a = 1 }, { b = 1, extra = 2 })
