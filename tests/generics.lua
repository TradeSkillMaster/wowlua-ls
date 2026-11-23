---@diagnostic disable: shadowed-local, undefined-global, unused-local
-- Test: @generic type parameter support

-- ── Simple pass-through generic ──────────────────────────────────────────────

---@generic T
---@param v T
---@return T
local function identity(v) return v end

local a = identity(42)
--    ^ hover: (local) a: number  def: local

local b = identity("hello")
--    ^ hover: (local) b: string  def: local

local c = identity(true)
--    ^ hover: (local) c: true

-- ── Constrained generic ─────────────────────────────────────────────────────

---@generic Num: number
---@param x Num
---@return Num
local function abslike(x) if x < 0 then return -x else return x end end

local d = abslike(10)
--    ^ hover: (local) d: number  def: local

-- ── No type-mismatch for generic params ─────────────────────────────────────

-- Should NOT warn: unconstrained generic params accept anything
identity("hello")

-- Should NOT warn: number satisfies constraint `number`
abslike(42)

-- ── Generic constraint violations ──────────────────────────────────────────

-- Should WARN: string does not satisfy constraint `number`
abslike("bad")
--      ^ diag: generic-constraint-mismatch

-- Should WARN: boolean does not satisfy constraint `number`
abslike(true)
--      ^ diag: generic-constraint-mismatch

---@generic T: string
---@param v T
---@return T
local function stronly(v) return v end

-- Should NOT warn: string satisfies constraint `string`
stronly("ok")

-- Should WARN: number does not satisfy constraint `string`
stronly(42)
--      ^ diag: generic-constraint-mismatch

-- ── Class constraint violations ────────────────────────────────────────────

---@class Animal
---@field name string

---@class Dog: Animal
---@field breed string

---@generic T: Animal
---@param pet T
---@return T
local function getName(pet) return pet end

---@type Animal
local animal = { name = "Buddy" }

---@type Dog
local dog = { name = "Rex", breed = "Lab" }

-- Should NOT warn: Animal satisfies Animal constraint
getName(animal)

-- Should NOT warn: Dog (subclass of Animal) satisfies Animal constraint
getName(dog)

-- Should WARN: number does not satisfy Animal constraint
getName(42)
--      ^ diag: generic-constraint-mismatch

-- ── TypeVariable passed to constrained generic (no false positive) ────

---@generic T: Animal
---@param pet T
---@return T
local function cloneAnimal(pet) return pet end

---@generic T: Animal
---@param pet T
---@return T
local function wrapAnimal(pet) return cloneAnimal(pet) end

-- Use wrapAnimal to avoid unused-function
wrapAnimal(animal)

-- ── Multiple generic params with union return ─────────────────────────────

---@generic T1, T2
---@param x T1
---@param y T2
---@return T1|T2
local function either(x, y) if x then return x else return y end end

local e = either(42, "hello")
--    ^ hover: (local) e: number | string  def: local

-- ── Backtick syntax ───────────────────────────────────────────────────────
-- `T` infers T from the string literal value as a class name.

---@class MyLib
---@field version number

---@generic T
---@param name `T`
---@return T
local function getByName(name) return _G[name] end

-- String literal matches a @class name → resolves to that class
local lib = getByName("MyLib")
--    ^ hover: (local) lib: MyLib {  def: local

-- String literal doesn't match any class → falls back to any (not string)
local unknown = getByName("nope")
--    ^ hover: (local) unknown: any  def: local

-- ── Array syntax in params ────────────────────────────────────────────────

---@generic T
---@param list T[]
---@return T
local function first(list) return list[1] end

-- T[] — T is inferred from array element types
local f = first({1, 2, 3})
--    ^ hover: (local) f: number

-- ── Parameterized table<K,V> ──────────────────────────────────────────────

---@generic K, V
---@param tbl table<K, V>
---@return V
local function getVal(tbl) local _, v = next(tbl) return v end

-- table<K,V> — V is inferred from table field value types
local v = getVal({x = 1, y = 2})
--    ^ hover: (local) v: number

-- ── @defclass: auto-create class from backtick string ──────────────────

---@class DefBase
---@field baseField string

---@defclass T
---@generic T: DefBase
---@param name `T`
---@return T
---@diagnostic disable-next-line: missing-return
local function defineClass(name) end

local MyClass = defineClass("MyClass")
local bf = MyClass.baseField
--    ^ hover: (local) bf: string  def: local

function MyClass:TestMethod()
    return 42
end

local tm = MyClass:TestMethod()
--    ^ hover: (local) tm: number  def: local
--                 ^ def: local

-- ── @defclass with @accessor ───────────────────────────────────────────

---@class AccBase
---@accessor __private private
---@field baseName string

---@defclass T
---@generic T: AccBase
---@param name `T`
---@return T
---@diagnostic disable-next-line: missing-return
local function makeAccClass(name) end

local AccThing = makeAccClass("AccThing")
function AccThing.__private:Secret()
    return 42
end

local s = AccThing:Secret()
--    ^ hover: (local) s: number
--                 ^ diag: access-private

-- ── @defclass with backtick vararg: embed extra parent classes ──────────
-- A `@defclass` factory whose `...` vararg is backtick-typed (`` @param ... `T` ``)
-- treats each string-literal argument as an existing class embedded as a parent
-- of the created class — the Ace `NewAddon(name, "AceEvent-3.0", …)` mixin idiom.

---@class EmbedBase
---@field baseField string

---@class EmbedMixinA
local EmbedMixinA = {}
function EmbedMixinA:mixinA() end

---@class EmbedMixinB
local EmbedMixinB = {}
function EmbedMixinB:mixinB() end

---@generic T: EmbedBase
---@defclass T : EmbedBase
---@param name `T`
---@param ... `T` @ class names to embed
---@return T
---@diagnostic disable-next-line: missing-return
local function makeEmbedded(name, ...) end

local Embedded = makeEmbedded("Embedded", "EmbedMixinA", "EmbedMixinB")
local ef = Embedded.baseField
--    ^ hover: (local) ef: string
-- Both embedded mixins' methods resolve (an unresolved call would surface as
-- undefined-field and fail the exhaustive diagnostic check).
Embedded:mixinA()
Embedded:mixinB()

function Embedded:useMixins()
    self:mixinA()
    self:mixinB()
end

-- ── Backtick generic from variable with string literal type ──────────────

---@class BtAlpha
---@field power number

---@class BtScale
---@field factor number

---@alias BtAnimType 'BtAlpha' | 'BtScale'

---@generic T
---@param animType `T`
---@return T
---@diagnostic disable-next-line: missing-return
local function createAnim(animType) end

---@class BtConfig
---@field type BtAnimType
local BtConfig = {}

-- Direct string literal still works
local directAnim = createAnim("BtAlpha")
--    ^ hover: (local) directAnim: BtAlpha {

-- Variable with string literal union type resolves classes via backtick
---@type BtConfig
local btCfg = nil
local _varAnim = createAnim(btCfg.type)
--    ^ hover: (local) _varAnim: BtAlpha | BtScale

-- Single string literal type from variable
---@type 'BtScale'
local singleLit = nil
local _singleAnim = createAnim(singleLit)
--    ^ hover: (local) _singleAnim: BtScale {

-- ── @return self (builder pattern) ───────────────────────────────────────

---@class SelfTest
---@field prop number
local SelfTest = {}

---@return self
function SelfTest:chain() return self end
--                ^ hover: (method) function SelfTest:chain()\n  -> self

---@return number
function SelfTest:value() return self.prop end

local chained = SelfTest:chain()
--      ^ hover: (local) chained: SelfTest {  def: local

-- Multi-chain: @return self preserves type through chain
local multi = SelfTest:chain():chain():chain()
--      ^ hover: (local) multi: SelfTest {  def: local

-- Non-self return after @return self chain
local sv = SelfTest:chain():value()
--    ^ hover: (local) sv: number  def: local
--                          ^ def: local

-- ── Backtick generic forwards a constrained type variable ─────────────────
-- A `T` param constrained `T: SomeClass`, forwarded into another `T` factory,
-- resolves the factory result to the constraint — so methods on the chained
-- result still resolve. (Regression: previously hover/def died on the chain
-- because the inner backtick saw a bare, unbound type variable.)

---@generic T: SelfTest
---@param kind `T`
---@return SelfTest
local function makeStyled(kind)
    return getByName(kind):chain()
--                         ^ hover: (method) function SelfTest:chain()\n  -> self
end

local styled = makeStyled("SelfTest")
--    ^ hover: (local) styled: SelfTest {  def: local

-- Unconstrained @generic T forwarded as backtick — falls back to any, not a crash
---@generic T
---@param kind `T`
---@return any
local function makeUnstyled(kind)
    return getByName(kind)
end

local u = makeUnstyled("nope")
--    ^ hover: (local) u: any  def: local

-- ── Recursive generic substitution: fun() return types ────────────────

---@generic T
---@param x T
---@return fun(): T
local function makeGetter(x) return function() return x end end

local getter = makeGetter(42)
--      ^ hover: (local) function getter()\n-> number

local getStr = makeGetter("hello")
--      ^ hover: (local) function getStr()\n-> string

-- fun() with param types containing generic
---@generic T
---@param x T
---@return fun(v: T): T
local function makeIdentity(x) return function(v) return v end end

local idNum = makeIdentity(42)
--      ^ hover: (local) function idNum(v: number)\n-> number

-- ── Recursive generic substitution: T[] return types ──────────────────

---@generic T
---@param x T
---@return T[]
local function wrapArray(x) return {x} end

local arr = wrapArray(42)
--    ^ hover: (local) arr: number[]

local sarr = wrapArray("hi")
--    ^ hover: (local) sarr: string[]

-- ── Recursive generic substitution: table<K,V> return types ───────────

---@generic V
---@param v V
---@return table<string, V>
local function wrapTable(v) return {x = v} end

local tbl = wrapTable(42)
--    ^ hover: (local) tbl: table<string, number>

-- ── @defclass with table literal field absorption ─────────────────────

---@class EnumObject
---@field HasValue fun(self: EnumObject, value: any): boolean

---@class EnumValue
---@field GetType fun(self: EnumValue): EnumObject

---@generic T: EnumObject
---@defclass T: EnumObject
---@param name `T`
---@param values T
---@return T
local function EnumNew(name, values) return values end

local STATE = EnumNew("STATE", {
    RESET = 1, ---@type EnumValue
    STARTED = 2, ---@type EnumValue
    DONE = 3, ---@type EnumValue
})

-- Fields from the table literal should be accessible
local r = STATE.RESET
--    ^ hover: (local) r: EnumValue

-- Methods from EnumObject parent should also be accessible
local hv = STATE:HasValue(r)
--    ^ hover: (local) hv: boolean

-- ── Parameterized class generic inference from receiver ────────────────

---@class Container<T>
---@field _value T
local Container = {}

---@return T
function Container:Get() return self._value end

---@param v T
function Container:Set(v) self._value = v end

-- @type with parameterized class: infer T from type_args
---@type Container<number>
local numBox = {}
local numVal = numBox:Get()
--      ^ hover: (local) numVal: number  def: local
--                    ^ def: local

---@type Container<string>
local strBox = {}
local strVal = strBox:Get()
--      ^ hover: (local) strVal: string  def: local

-- @param with parameterized class: infer T from param type_args
---@param c Container<boolean>
local function extractBool(c)
    local bv = c:Get()
--        ^ hover: (local) bv: boolean
    return bv
end
extractBool(numBox) -- use to avoid unused-function
--          ^ diag: type-mismatch

-- Matching type argument: no variance mismatch
---@type Container<boolean>
local boolBox = {}
extractBool(boolBox)

-- Union type argument: not all members compatible → type-mismatch
---@type Container<boolean | number>
local unionBox = {}
extractBool(unionBox)
--          ^ diag: type-mismatch

-- ── Identity-forwarding parameterized subclass: type args compared ──────

---@class SubContainer<T> : Container<T>
local SubContainer = {}

---@type SubContainer<number>
local subNum = {}
extractBool(subNum)   -- subclass with mismatched type arg
--          ^ diag: type-mismatch

-- Subclass inherits the parent's parameterized method through T forwarding
local subVal = subNum:Get()
--    ^ hover: (local) subVal: number

---@type SubContainer<boolean>
local subBool = {}
extractBool(subBool)  -- subclass with matching type arg: clean

-- Union type arg where only some members are compatible: flags
---@param c Container<string | number>
local function acceptStringOrNum(c) return c:Get() end
---@type Container<number | false>
local falseBox = {}
acceptStringOrNum(falseBox)
--               ^ diag: type-mismatch
acceptStringOrNum(numBox)  -- Container<number>: number assignable to string|number: clean

-- Union type arg where all members are compatible: clean
---@type Container<number>
local numBox2 = {}
acceptStringOrNum(numBox2)

-- Non-identity parameterized parent is now linked (binding T's parent to a
-- concrete `string`), but the child's own arg `number` still mismatches the
-- expected `Container<boolean>`, so the type-mismatch is preserved.
---@class FixedContainer<T> : Container<string>
local FixedContainer = {}

---@type FixedContainer<number>
local fixedNum = {}
extractBool(fixedNum)
--          ^ diag: type-mismatch

-- ── Class generic T flows into callback parameter types ──────────────────

---@class CallbackBox<T>
local CallbackBox = {}

---@param func fun(value: T)
---@return self
function CallbackBox:Apply(func) return self end

---@param func fun(value: T): T
---@return self
function CallbackBox:Transform(func) return self end

---@type CallbackBox<boolean>
local cbBox = {}
cbBox:Apply(function(value)
    local cbVal = value
    --      ^ hover: (local) cbVal: boolean
end)

cbBox:Transform(function(value)
    local cbVal2 = value
    --      ^ hover: (local) cbVal2: boolean
    return value
end)

-- ── Multi-type-param class: positional mapping ────────────────────────────

---@class PairBox<K, V>
local PairBox = {}

---@param func fun(key: K, val: V)
---@return self
function PairBox:Each(func) return self end

---@type PairBox<string, number>
local pb = {}
pb:Each(function(key, val)
    local k = key
    --    ^ hover: (local) k: string
    local v = val
    --    ^ hover: (local) v: number
end)

-- ── Class generic T inside structural callback param types ────────────────

---@class StructBox<T>
local StructBox = {}

---@param func fun(values: T[])
---@return self
function StructBox:EachArray(func) return self end

---@param func fun(map: table<string, T>)
---@return self
function StructBox:EachMap(func) return self end

---@param func fun(value: T): T[]
---@return self
function StructBox:MapArray(func) return self end

---@type StructBox<boolean>
local sb = {}
sb:EachArray(function(values)
    local sbArr = values
    --      ^ hover: (local) sbArr: boolean[]
    local sbElem = values[1]
    --      ^ hover: (local) sbElem: boolean
end)

sb:EachMap(function(map)
    local sbVal = map["x"]
    --      ^ hover: (local) sbVal: boolean
end)

sb:MapArray(function(value)
    local sbInput = value
    --      ^ hover: (local) sbInput: boolean
    return { value }
end)

-- ── Function-level @generic flows into callback parameter types ───────────
-- Regression: a @generic on the *function* (not on a class/receiver) must reach
-- an inline callback's params. The type var binds from a sibling argument (e.g.
-- `V`/`K` from a `table<K, V>` arg), so it is only known after generic inference.

---@class FeElem
---@field id number

---@generic K, V
---@param tbl table<K, V>
---@param callback fun(value: V, index: K)
---@return table<K, V>
local function feForEach(tbl, callback) return tbl end

---@type FeElem[]
local feArr = {}
feForEach(feArr, function(value, index)
    local feV = value
    --      ^ hover: (local) feV: FeElem
    local feI = index
    --      ^ hover: (local) feI: number
end)

---@type table<string, FeElem>
local feMap = {}
feForEach(feMap, function(value, index)
    local feMapV = value
    --      ^ hover: (local) feMapV: FeElem
    local feMapK = index
    --      ^ hover: (local) feMapK: string
end)

-- Repeated `_` params each take their own position's type.
feForEach(feMap, function(_, _)
--                        ^ hover: (param) _: FeElem
--                           ^ hover: (param) _: string
end)

-- Same, but the generic function is a module-table field (dot call).
local FeUtils = {}

---@generic K, V
---@param tbl table<K, V>
---@param callback fun(value: V, index: K)
function FeUtils.ForEach(tbl, callback) end

FeUtils.ForEach(feArr, function(value)
    local feModV = value
    --      ^ hover: (local) feModV: FeElem
end)

-- ── Generic inference from union of array types ───────────────────────────

---@class GenItemKey
---@field id number
local GenItemKey = {}

---@generic V
---@param list V[]
---@param val V
local function genericInsert(list, val) end

---@type (string|number)[]
local unionArr = {}
genericInsert(unionArr, "hi")

---@type string[] | GenItemKey[]
local unionOfArrays = {}
genericInsert(unionOfArrays, "hi")

-- ── Nil-union does not trigger generic constraint mismatch ───────────────

---@generic T: table
---@param tbl T
---@return T
local function passthrough(tbl) return tbl end

-- nil | table should NOT trigger generic-constraint-mismatch (nil caught by need-check-nil)
---@type table?
local maybeTable = {}
passthrough(maybeTable)

-- Pure nil should still trigger generic-constraint-mismatch
passthrough(nil)
--          ^ diag: generic-constraint-mismatch

-- Number constraint: number? should not trigger generic-constraint-mismatch
---@type number?
local maybeNum = 5
abslike(maybeNum)

-- String does not satisfy number constraint (even without nil)
abslike("bad2")
--      ^ diag: generic-constraint-mismatch

-- ── And short-circuit narrowing with generic constraints ─────────────────

-- `x and func(x, y)` should not trigger generic-constraint-mismatch
-- because x is narrowed to non-nil in the right operand of `and`.
---@generic N: number
---@param a N
---@param b N
---@return N
local function numMin(a, b) if a < b then return a else return b end end

---@type number?
local accum

---@type number
local childVal = 10

-- accum may be nil, but in `accum and numMin(accum, childVal)`, accum is
-- narrowed to non-nil for the RHS. The generic should infer from childVal.
accum = accum and numMin(accum, childVal) or childVal

-- ── Unresolved generic type variable should be dropped from union/intersection ──

---@generic T, Tp
---@param a `T`
---@param b? `Tp`
---@return T & Tp
---@diagnostic disable-next-line: missing-return
local function makeIntersection(a, b) end

-- When only T is resolved (b is omitted), Tp should be dropped — not shown as "& Tp"
local justT = makeIntersection("Animal")
--    ^ hover: (local) justT: Animal

-- ── Infer T from `fun(): T` parameter ────────────────────────────────────────

---@class GenMyClass
---@field gx number
local GenMyClass = {}

---@generic T
---@param factory fun(): T
---@return T
---@diagnostic disable-next-line: missing-return
local function makeFromFactory(factory) end

-- Passing a class table — it's callable as a constructor, so its own type is T.
local gm1 = makeFromFactory(GenMyClass)
--    ^ hover: (local) gm1: GenMyClass

-- Non-generic callback: class table is NOT a fun(): string factory — should still error.
---@param cb fun(): string
---@diagnostic disable-next-line: missing-return
local function callWithStringFactory(cb) end
callWithStringFactory(GenMyClass)
--                    ^ diag: type-mismatch

-- Passing an inline function whose first return is a class — T is extracted from the return annotation.
local gm2 = makeFromFactory(function() return GenMyClass end)
--    ^ hover: (local) gm2: GenMyClass

-- ── Infer T from `(fun(): T) | T` union parameter ───────────────────────────

---@generic T
---@param createFunc (fun(): T) | T
---@return T
---@diagnostic disable-next-line: missing-return
local function newFromUnion(createFunc) end

-- Direct class argument matches the `T` alternative.
local un1 = newFromUnion(GenMyClass)
--    ^ hover: (local) un1: GenMyClass

-- Inline function matches the `fun(): T` alternative.
local un2 = newFromUnion(function() return GenMyClass end)
--    ^ hover: (local) un2: GenMyClass

-- ── Infer T from `fun(): T?` parameter (optional return) ─────────────────────
-- When the param annotation is `fun(): T?`, T should be bound from the argument
-- function's return type with nil stripped.

---@return number?
local function maybeNumber() return 1 end

---@return string
local function alwaysString() return "" end

---@generic T
---@param factory fun(): T?
---@return T
---@diagnostic disable-next-line: missing-return
local function makeFromOptionalFactory(factory) end

local optF1 = makeFromOptionalFactory(maybeNumber)
--    ^ hover: (local) optF1: number

local optF2 = makeFromOptionalFactory(alwaysString)
--    ^ hover: (local) optF2: string

-- Bare nil return: T should not bind to nil, leaving the result unresolved.
---@return nil
local function returnsNil() return nil end
local optF3 = makeFromOptionalFactory(returnsNil)
--    ^ hover: (local) optF3: never

-- Chained method call on parameterized class with fun(): T? generic binding.
---@class OptContainer<T>
local OptContainer = {}

---@generic T
---@param factory fun(): T?
---@return OptContainer<T>
---@diagnostic disable-next-line: missing-return
function OptContainer.Create(factory) end

---@param handler fun(value: T): boolean
---@return self
---@diagnostic disable-next-line: missing-return
function OptContainer:Handle(handler) end

---@diagnostic disable-next-line: missing-return
OptContainer.Create(maybeNumber):Handle(function(value)
--                                                ^ hover: (param) value: number
    local optSum = value + 1
    --    ^ hover: (local) optSum: number
end)

-- ── Parameterized return type carries inferred T to method calls ─────────────
-- Regression: `New` returns `ObjectPool<T>`, so `pool:Get()` should resolve
-- to `T` via the receiver-type_args path (common object pool pattern).

---@class GenPool<T>
local GenPool = {}

---@return T
---@diagnostic disable-next-line: missing-return
function GenPool:PoolGet() end

---@generic T
---@param createFunc (fun(): T) | T
---@return GenPool<T>
---@diagnostic disable-next-line: missing-return
local function NewPool(createFunc) end

-- Direct local assignment. `pool` has no `---@type`, so version.type_args
-- is empty — the SymbolRef → type_source fallback into `call_type_args`
-- is what carries T here.
local pool = NewPool(GenMyClass)
--    ^ hover: (local) pool: GenPool<GenMyClass>
local pooled = pool:PoolGet()
--    ^ hover: (local) pooled: GenMyClass

-- Explicit `---@type Pool<X>` on the local: the version.type_args branch
-- (not the type_source fallback) supplies T.
---@type GenPool<GenMyClass>
local typedPool = {}
--    ^ hover: (local) typedPool: GenPool<GenMyClass>
local typedPooled = typedPool:PoolGet()
--    ^ hover: (local) typedPooled: GenMyClass

-- Call return stored in a table field (no `---@type` annotation): type_args
-- must flow from the call expression through the FieldAccess path's
-- `call_type_args` lookup on the field's stored expr.
local genPrivate = {
    pool = NewPool(GenMyClass)
}
local pooled2 = genPrivate.pool:PoolGet()
--    ^ hover: (local) pooled2: GenMyClass
genPrivate.pool:PoolGet()
--         ^ hover: (field) pool: GenPool<GenMyClass>

-- Use functions to avoid unused-function diagnostic
-- Multi-generic union: a param annotated `(fun(): T) | U` should let both T
-- and U bind independently (regression: the old single-break iteration
-- stopped after any member bound a generic, suppressing later inference).
---@generic T, U
---@param a (fun(): T) | U
---@return T
---@return U
---@diagnostic disable-next-line: missing-return
local function multiGen(a) end

local mt = multiGen(GenMyClass)
--    ^ hover: (local) mt: GenMyClass

-- ── Receiver-bound generic enforces @param type (Gap 3) ──────────────────────

---@class GenCBR<F>
local GenCBR = {}

---@param func F
function GenCBR:Register(func) end

---@type GenCBR<fun()>
local voidReg = {}

---@param x number
local function wrongHandler(x) end

voidReg:Register(wrongHandler)
--               ^ diag: type-mismatch

local function rightHandler() end
voidReg:Register(rightHandler)

-- Primitive generic receiver-bound also enforces @param.
---@class GenContainerStrict<T>
local GenContainerStrict = {}

---@param v T
function GenContainerStrict:Put(v) end

---@type GenContainerStrict<number>
local nbox = {}

nbox:Put("hi")
--       ^ diag: type-mismatch

nbox:Put(5)

_G.useGap3 = { wrongHandler, rightHandler }

-- ── @type on a table-constructor field propagates type_args (Gap 2) ──────────

---@class GenPoolFC<T>
local GenPoolFC = {}

---@return T
---@diagnostic disable-next-line: missing-return
function GenPoolFC:Get() end

---@return GenPoolFC
---@diagnostic disable-next-line: missing-return
function GenPoolFC.NewFC() end

-- preceding-line @type (common private-table idiom in WoW addons)
local tblPrim = {
    ---@type GenPoolFC<number>
    pool = GenPoolFC.NewFC(),
}
local vPrim = tblPrim.pool:Get()
--    ^ hover: (local) vPrim: number

-- inline trailing @type
local tblInline = {
    pool = GenPoolFC.NewFC(), ---@type GenPoolFC<string>
}
local vInline = tblInline.pool:Get()
--    ^ hover: (local) vInline: string

_G.useGap2 = { tblPrim, tblInline }

-- ── fun() as a type arg through @field works (Gap 1) ─────────────────────────

---@class PoolForFun<T>
local PoolForFun = {}

---@return T
---@diagnostic disable-next-line: missing-return
function PoolForFun:GetFun() end

---@class FieldFunService
---@field pool PoolForFun<fun(x: number): string>
local FieldFunService = {}

function FieldFunService:ProbeFun()
    local v = self.pool:GetFun()
    --    ^ hover: (local) function v(x: number)\n-> string
    return v
end

-- Primitive type arg through @field keeps working (regression).
---@class FieldPrimService
---@field pool PoolForFun<number>
local FieldPrimService = {}

function FieldPrimService:ProbePrim()
    local v = self.pool:GetFun()
    --    ^ hover: (local) v: number
    return v
end

-- fun() type arg via @type on a table-constructor field (Gap 1 + Gap 2 together).
local tblFun = {
    ---@type PoolForFun<fun(k: string): boolean>
    pool = {},
}
local vFun = tblFun.pool:GetFun()
--    ^ hover: (local) function vFun(k: string)\n-> boolean

_G.useGap1 = { FieldFunService, FieldPrimService, tblFun }

-- ── Forwarding optional generic param ───────────────────────────────────────
-- Passing a `@param x? P` to another function with `@param y? P` must not
-- produce a false type-mismatch (TypeVariable in arg survives substitution).

---@class ForwardBase
---@field name string

---@generic P: ForwardBase
---@param x? P
---@return P
local function innerForward(x)
    return x
end

---@generic P: ForwardBase
---@param x? P
---@return P
local function outerForward(x)
    return innerForward(x)
end

-- ── Field-assignment type_args propagation ──────────────────────────────────
-- When a generic call return is stored via field assignment (not table
-- constructor), type_args must propagate through the FieldAccess chain.

-- Case 1: standalone factory function → field assignment (works via call_type_args)
local genPrivate2 = {}
genPrivate2.pool = NewPool(GenMyClass)

local pooled3 = genPrivate2.pool:PoolGet()
--    ^ hover: (local) pooled3: GenMyClass

-- Case 2: class method using class type param directly (no @generic on method).
-- The `@param obj T` references the class-level <T>, so type_args must propagate
-- from the Pool.New() call through the field assignment to the method call.
---@class FieldPool<T>
local FieldPool = {}

---@generic T
---@param cls T
---@return FieldPool<T>
---@diagnostic disable-next-line: missing-return
function FieldPool.Create(cls) end

---@param obj T
function FieldPool:Recycle(obj) end

---@return T
---@diagnostic disable-next-line: missing-return
function FieldPool:Get() end

local fp = {}
fp.catPool = FieldPool.Create(GenMyClass)

local fpItem = fp.catPool:Get()
--    ^ hover: (local) fpItem: GenMyClass

---@param task GenMyClass
local function freeTask(task)
    fp.catPool:Recycle(task)
end

-- ── Class-level generics inherited by nested sub-table methods ──────────────
-- Methods on intermediate sub-tables (e.g. MyClass.__private:init) should
-- inherit class-level type params from the root class.

---@alias MapKeyType
---|'"string"'
---|'"number"'

---@class GenericMap<K:MapKeyType,V>

local GenericMap = {} ---@type GenericMap

GenericMap.__private = {}

---@param keyType `K`
---@param valueType `V`
---@param lookupFunc fun(key: K): V
function GenericMap.__private:Init(keyType, valueType, lookupFunc)
    self._keyType = keyType
    self._valueType = valueType
    self._func = lookupFunc
end

-- Nearest class wins in 3+ level chain: Outer.Inner.sub:Method inherits
-- from Inner (nearest), not Outer. Using U (from NestInner) should work;
-- if the walk incorrectly picked NestOuter, U would be undefined.

---@class NestOuter<T>

---@class NestInner<U>

local NestOuter = {} ---@type NestOuter
NestOuter.NestInner = {} ---@type NestInner
NestOuter.NestInner.sub = {}

---@param val U
---@return U
function NestOuter.NestInner.sub:Transform(val)
    return val
end

-- ── Class table assignable to generic table<K, V> param ────────────────────
-- A @class table passed to a @param tbl table<K, V> should not trigger
-- type-mismatch when generics are unbound (class tables ARE tables).
---@class GenClassForNext
---@field name string
---@field count number

---@generic K, V
---@param tbl table<K, V>
---@return K?
---@return V?
local function generic_next_like(tbl) end

---@type GenClassForNext
local classItem = nil
generic_next_like(classItem)

-- ── Backtick generic with primitive type names ────────────────────────────
-- Regression: `"string"` passed to a backtick param should resolve to the
-- primitive `string` type, not the `stringlib` class from stubs.

---@generic T: string|number|boolean
---@param fieldType `T`
---@param func fun(): T
---@return T
local function makeField(fieldType, func) return func() end

---@return string
---@diagnostic disable-next-line: redefined-local
local function getName() return "" end

local f1 = makeField("string", getName)
--    ^ hover: (local) f1: string  def: local

---@return number
local function getCount() return 0 end

local f2 = makeField("number", getCount)
--    ^ hover: (local) f2: number  def: local

-- ── Array element type from union with hash table ─────────────────────────
-- Regression: V[] generic should only bind from array members, not table<K,V>

---@generic V
---@param tbl V[]
---@return fun(): number, V
---@diagnostic disable-next-line: missing-return
local function ReverseIPairs(tbl) end

---@type number[] | table<string, true>
local mixedUnion = {}

for _, val in ReverseIPairs(mixedUnion) do
    local captured = val
--        ^ hover: (local) captured: number  def: local
end

-- ── Reassigned parameter is NOT a pass-through generic ────────────────────────
-- Regression: a param returned *after reassignment* (`idx = idx - 1; return idx`)
-- returns the new value, not the caller's argument, so it must not synthesize an
-- implicit generic `T`. Blizzard's `ipairs_reverse` Enumerator did exactly this;
-- the bogus `index: T1` leaked into an inferred-return stub as an unbindable type
-- variable, so `for i in ipairs_reverse(...)` showed `i: never`. `idx` must infer
-- as `number` (proven by `idx - 1`), not a free type variable.
local function reverseStep(arr, idx)
    idx = idx - 1
--  ^ hover: (param) idx: number
    local value = arr[idx]
    if value ~= nil then
        return idx, value
    end
end

local ri, rv = reverseStep({ 1, 2, 3 }, 3)
--    ^ hover: (local) ri: number?
--        ^ hover: (local) rv: any?

-- ── Method hover substitutes class type vars from parameterized receiver ──────
-- Regression: hovering a method whose @param/@return uses the class type
-- variable T should display the concrete bound type (e.g. `string`) when the
-- receiver is a parameterized instance like Holder<string>, instead of the bare
-- `T` (param) or the type-arg-less `Holder` (return).

---@class Holder<T>
local Holder = {}

---@param fn fun(value: T)
---@return Holder<T>
function Holder:ApplyTo(fn) return self end

---@return Holder<string>
---@diagnostic disable-next-line: missing-return
local function makeStringHolder() end

local strHolder = makeStringHolder()
strHolder:ApplyTo(function(v) end)
--        ^ hover: (method) function Holder:ApplyTo(fn: fun(value: string))\n  -> Holder<string>

-- ── Method return hover binds class type var to an optional (union) arg ───────
-- Regression: a method returning `Other<T>` on a receiver `Carrier<string?>`
-- must show `-> Other<string?>`. The resolved return type drops the class type
-- args, so the raw annotation is re-substituted; the substituted concrete type
-- (`string?`, a union) must not be re-validated as a type name.

---@class Carrier<T>
local Carrier = {}

---@class Other<T>
local Other = {}

---@return Other<T>
---@diagnostic disable-next-line: missing-return
function Carrier:Wrap() end

---@type Carrier<string?>
local optCarrier
local wrapped = optCarrier:Wrap()
--                         ^ hover: (method) function Carrier:Wrap()\n  -> Other<string?>

-- ── Definition hover keeps explicit parameterized return type args ────────────
-- Regression: hovering a method *definition* with an explicit
-- `@return Box3<string?>` must show `-> Box3<string?>`, not the bare `Box3`.
-- This is the non-generic-receiver case (no type-var substitution): the
-- resolved return type still drops the class type args, so the raw annotation
-- must be used directly.

---@class Box3<T>
local Box3 = {}

---@class Container3
local Container3 = {}

---@return Box3<string?>
---@diagnostic disable-next-line: missing-return
function Container3:GetBox() end
--                  ^ hover: (method) function Container3:GetBox()\n  -> Box3<string?>

-- ── Inferred return propagates class type args through a passthrough ──────────
-- Regression: a function with NO @return annotation that returns a
-- parameterized-class value should let callers see the concrete type args
-- (e.g. Box2<number>), so a downstream callback param resolves to the bound
-- type. Type args are tracked out-of-band, so the inferred-return path must
-- propagate them into the call site.

---@class Box2<T>
local Box2 = {}

---@param fn fun(value: T)
function Box2:Each(fn) end

---@type Box2<number>
local boxedNum

local function getBox() return boxedNum end

local gotBox = getBox()
--    ^ hover: (local) gotBox: Box2<number>
gotBox:Each(function(n) end)
--                   ^ hover: (param) n: number

-- ── Infer generic from function argument's parameter types ────────────────

---@param x number
---@param y number
---@return number
local function mathRound(x, y) return x end

---@generic A
---@param map (fun(value: number, arg: A): any)|string|number|table
---@param arg? A
---@return string
local function funParamApply(map, arg)
    return ""
end

-- Passing mathRound (2-param function) should bind A = number
-- so `arg` accepts a number without type-mismatch.
local fpResult1 = funParamApply(mathRound, 42)
--    ^ hover: (local) fpResult1: string

---@param x number
---@return string
local function numToStr(x) return tostring(x) end

-- Passing numToStr (1-param function) should leave A unbound
-- so calling with no second arg is fine.
local fpResult2 = funParamApply(numToStr)
--    ^ hover: (local) fpResult2: string

-- Non-function argument (string) to union param — A stays unbound,
-- no type-mismatch because arg? is optional.
local fpResult3 = funParamApply("someKey")
--    ^ hover: (local) fpResult3: string

-- Unannotated function — no @param annotations means param_types is None,
-- A stays unbound. No type-mismatch because arg? is optional.
local function unannotated(x, y) return x end
local fpResult4 = funParamApply(unannotated)
--    ^ hover: (local) fpResult4: string

-- Generic already bound from return type — param binding doesn't overwrite.
---@generic R
---@param f (fun(x: R): R)|string
---@param fallback? R
---@return R
local function retBound(f, fallback)
    return fallback
end

---@param x number
---@return number
local function numId(x) return x end
-- R is bound to number from return type; param binding also sees number,
-- !subs.contains_key guard prevents overwrite — result stays number.
local fpResult5 = retBound(numId)
--    ^ hover: (local) fpResult5: number

-- Wrong-typed second arg triggers type-mismatch when A is bound from
-- function param types.
local fpResult6 = funParamApply(mathRound, "oops")
--    ^ hover: (local) fpResult6: string
--                                ^ diag: type-mismatch

-- ── Optional generic param after a nil arg (no false type-mismatch) ────────
-- Regression: `@param key? K` resolves to `K | nil`. When an earlier arg binds
-- a sibling generic from a nil value, substitution must not drop the unbound
-- `K` and collapse `K | nil` to `nil` (which produced a bogus `expected nil`).

---@generic V, K
---@param value V
---@param key? K
local function ignoreIfEquals(value, key) return value, key end

ignoreIfEquals(nil, "someKey")

-- A non-nil first arg binding V must also leave the optional K param clean.
ignoreIfEquals(42, "anotherKey")

-- The fix must NOT over-suppress: when the optional param references a generic
-- that IS bound from a sibling argument, a real mismatch is still reported.
-- Here `key? V` resolves to `V | nil`; V is bound to number by `value`, so a
-- string key remains a genuine type-mismatch (expected `number?`).
---@generic V
---@param value V
---@param key? V
local function pairSameGeneric(value, key) return value, key end

pairSameGeneric(5, "str")
--                 ^ diag: type-mismatch

pairSameGeneric(5, 7)

-- Class-level generics should work even when the variable name
-- differs from the class name.
---@class GenericBucket<T>
---@field items T[]
local MyBucket = {}

---@param item T
function MyBucket:Add(item) end

---@type GenericBucket<number>
local nb
nb:Add(42)
--  ^ hover: (method) function GenericBucket:Add(item: number)

-- ── Owner class from field @type, not name collision ────────────────────────
-- When a field name collides with an unrelated class, the @type annotation
-- on the field assignment should determine the owner class for methods.

---@class OwnerTarget<T>

---@class OwnerDecoy<U>

local nsOwn = {}
---@type OwnerTarget<string>
nsOwn.OwnerDecoy = {}

-- The method's T should come from OwnerTarget (via @type), not OwnerDecoy.
-- Without the fix, T would be unresolved (?) because OwnerDecoy uses U, not T.
---@param item T
function nsOwn.OwnerDecoy:Push(item) end
--                              ^ hover: (param) item: T

-- ── Non-doc comment between @class and assignment ───────────────────────────
-- Annotation linkage should survive intervening non-doc comments.

---@class LinkedClass<V>
---@field value V
-- This non-doc comment should not break @class linkage.
local LinkedClass = {}

---@param v V
function LinkedClass:Set(v) end

---@type LinkedClass<string>
local lc
lc:Set("hello")
--  ^ hover: (method) function LinkedClass:Set(v: string)

-- ── Parameterized alias type-param constraints ──────────────────────────────
-- `@alias Foo<T: Constraint>` enforces the bound at every use site (the alias is
-- purely substituted, so there is no call site — the check runs on the annotation).

---@class Rock

---@alias AnimalWrap<T: Animal> { value: T }

-- Should NOT warn: Dog is a subclass of Animal.
---@type AnimalWrap<Dog>
local awGood

-- Should NOT warn: Animal satisfies its own constraint.
---@type AnimalWrap<Animal>
local awExact

-- Should WARN: Rock is unrelated to Animal.
---@type AnimalWrap<Rock>
local awBadClass
-- ^ diag: generic-constraint-mismatch

-- Should WARN: a primitive does not satisfy a class constraint.
---@type AnimalWrap<number>
local awBadPrim
-- ^ diag: generic-constraint-mismatch

-- Constraint enforced in @param position.
---@param w AnimalWrap<Rock>
local function useAnimalWrap(w) end
-- ^ diag: generic-constraint-mismatch

-- Constraint enforced in @return position.
---@param r Rock
---@return AnimalWrap<Rock>
local function makeAnimalWrap(r) return { value = r } end
-- ^ diag: generic-constraint-mismatch

-- Constraint enforced in @field position.
---@class WrapHolder
---@field w AnimalWrap<Rock>
-- ^ diag: generic-constraint-mismatch

-- No false positive: an alias whose body forwards its own (constrained) type
-- parameter to another constrained alias — T is a type variable, not a concrete
-- type, so it is skipped.
---@alias AnimalWrapOuter<T: Animal> AnimalWrap<T>

-- No false positive: a function's constrained generic flowing into the alias arg.
---@generic U: Animal
---@param u U
---@return AnimalWrap<U>
local function wrapGeneric(u) return { value = u } end

-- No false positive on an unconstrained parameterized alias.
---@alias FreeWrap<T> T[]
---@type FreeWrap<Rock>
local freeWrap

-- ── Constrained @class type-param: subclass type arg ─────────────────────────
-- Regression: a `@class C<T: Base>` used with a *subclass* of Base as the type
-- argument must NOT warn. The class-type-param constraint check previously used
-- only the bare `ValueType::is_assignable_to`, which can't walk parent classes,
-- so any non-identical subtype was rejected. Now it also tries `is_table_subtype`.

---@class AnimalCage<T: Animal>
---@field occupant T
local AnimalCage = {}

-- No false positive: Dog is a subclass of Animal.
---@param c AnimalCage<Dog>
local function useDogCage(c) end

-- No false positive: Animal satisfies its own constraint.
---@type AnimalCage<Animal>
local animalCage

-- Should WARN: Rock is unrelated to Animal.
---@param c AnimalCage<Rock>
local function useRockCage(c) end
--    ^ diag: generic-constraint-mismatch

_G.useClassConstraints = { useDogCage, useRockCage, animalCage }

_G.useAliasConstraints = { useAnimalWrap, makeAnimalWrap, wrapGeneric, awGood, awExact, awBadClass, awBadPrim, freeWrap }

_G.useGeneric = { makeGetter, makeIdentity, wrapArray, wrapTable, EnumNew, genericInsert, passthrough, numMin, makeIntersection, makeFromFactory, callWithStringFactory, newFromUnion, NewPool, multiGen, outerForward, FieldPool, freeTask, GenericMap, NestOuter, generic_next_like, makeField, f1, f2, ReverseIPairs, mixedUnion, gm1, gm2, mathRound, funParamApply, numToStr, unannotated, retBound, numId, ignoreIfEquals, pairSameGeneric, Holder, MyBucket, nb, nsOwn, LinkedClass, lc }

-- Generic binding through an intersection-shaped param, directly and through a
-- parameterized alias: `V[]` binds V from the array facet and `{[K]: V}` binds
-- K from the map facet only — the array facet is `number`-keyed and must not
-- widen K to `number | string`.
---@alias OrderedList<K,V>: V[]&{[K]: V}

---@generic K, V
---@param tbl OrderedList<K,V>
---@param index number
---@return K
---@return V
---@diagnostic disable-next-line: missing-return
local function orderedGet(tbl, index) end

---@generic K, V
---@param tbl V[]&{[K]: V}
---@return K
---@return V
---@diagnostic disable-next-line: missing-return
local function facetsGet(tbl) end

---@type OrderedList<string, number>
local ordered = {}
local okey, oval = orderedGet(ordered, 1)
--    ^ hover: (local) okey: string
--          ^ hover: (local) oval: number
local fkey, fval = facetsGet(ordered)
--    ^ hover: (local) fkey: string
--          ^ hover: (local) fval: number

_G.useIntersectionGenerics = { orderedGet, facetsGet, ordered, okey, oval, fkey, fval }

-- ── Class type params bind in field reads ───────────────────────────────────
-- A `@field value T` read through a receiver that instantiates the class
-- (`---@type FieldBox<boolean>`, a field typed `FieldBox<boolean>`, a parent
-- binding) reads the bound type, not the bare type param.

---@class FieldBox<T>
---@field value T
---@field items T[]
---@field cb fun(v: T): T
---@field opt T?
local FieldBox = {}

---@return T
function FieldBox:Get()
    local own = self.value
    --    ^ hover: (local) own: T
    --               ^ hover: (field) value: T
    return own
end

---@class FieldBoxHolder
---@field box FieldBox<boolean>

---@type FieldBoxHolder
local fbHolder = {}
local fbHeld = fbHolder.box.value
--    ^ hover: (local) fbHeld: boolean
--                      ^ hover: (field) box: FieldBox<boolean>
--                          ^ hover: (field) value: boolean

---@type FieldBox<number>
local fbNum = {}
local fbVal = fbNum.value
--    ^ hover: (local) fbVal: number
--                  ^ hover: (field) value: number
local fbItem = fbNum.items[1]
--    ^ hover: (local) fbItem: number
local fbOpt = fbNum.opt
--    ^ hover: (local) fbOpt: number?
local fbCb = fbNum.cb(1)
--    ^ hover: (local) fbCb: number

-- Inherited fields bind through the parent's args, in the declaring class's
-- names: `FieldBoxFixed<T> : FieldBox<string>` reads `value` as `string`.
---@class FieldBoxSub<T> : FieldBox<T>

---@class FieldBoxFixed<T> : FieldBox<string>
---@field extra T

---@class FieldBoxBool : FieldBox<boolean>

---@type FieldBoxSub<number>
local fbSub = {}
local fbSubVal = fbSub.value
--    ^ hover: (local) fbSubVal: number

---@type FieldBoxFixed<number>
local fbFixed = {}
local fbFixedVal, fbFixedExtra = fbFixed.value, fbFixed.extra
--    ^ hover: (local) fbFixedVal: string
--                ^ hover: (local) fbFixedExtra: number

---@type FieldBoxBool
local fbBool = {}
local fbBoolVal = fbBool.value
--    ^ hover: (local) fbBoolVal: boolean

-- A field typed with the outer class's param carries the outer binding.
---@class FieldBoxOuter<T>
---@field inner FieldBox<T>

---@type FieldBoxOuter<string>
local fbOuter = {}
local fbInner = fbOuter.inner.value
--    ^ hover: (local) fbInner: string
--                      ^ hover: (field) inner: FieldBox<string>

-- Optional receivers and narrowed reads keep the args (fields and methods).
---@type FieldBox<number>?
local fbMaybe = nil
local fbAnd = fbMaybe and fbMaybe.value
--    ^ hover: (local) fbAnd: number?
local fbAndGet = fbMaybe and fbMaybe:Get()
--    ^ hover: (local) fbAndGet: number?
if fbMaybe then
    local fbIn = fbMaybe.value
    --    ^ hover: (local) fbIn: number
end

---@param p FieldBox<number>?
local function fbEarly(p)
    if not p then return end
    local fbEarlyVal = p.value
    --    ^ hover: (local) fbEarlyVal: number
    local fbEarlyGet = p:Get()
    --    ^ hover: (local) fbEarlyGet: number
    return fbEarlyVal, fbEarlyGet
end

_G.useFieldBoxes = { fbEarly }

-- A parameterized alias of a generic class binds the class's params from the
-- alias's args, in the class's order.
---@class FieldPair<K, V>
---@field key K
---@field val V

---@alias StrFieldPair<V> FieldPair<string, V>
---@alias SwapFieldPair<X, Y> FieldPair<Y, X>

---@class FieldPairHolder
---@field swapped SwapFieldPair<number, string>

---@type StrFieldPair<number>
local fpStr = {}
local fpKey, fpVal = fpStr.key, fpStr.val
--    ^ hover: (local) fpKey: string
--           ^ hover: (local) fpVal: number

---@type SwapFieldPair<number, string>
local fpSwap = {}
local fpSwapKey = fpSwap.key
--    ^ hover: (local) fpSwapKey: string

---@type FieldPairHolder
local fpHolder = {}
local fpHeldVal = fpHolder.swapped.val
--    ^ hover: (local) fpHeldVal: number
--                         ^ hover: (field) swapped: FieldPair<string, number>

-- A return naming a generic the call leaves unbound, beside one it binds, isn't
-- that generic (`string | U` with the argument left out): the call stays
-- unresolved there. Passed, it binds as usual.
---@generic T, U
---@param count T
---@param fallback? U
---@return T, string | U
local function countAndLabel(count, fallback) return count, fallback or "" end
local labelCount, omittedLabel = countAndLabel(3)
--    ^ hover: (local) labelCount: number
--                ^ hover: (local) omittedLabel: ?
local givenCount, givenLabel = countAndLabel(3, true)
--                ^ hover: (local) givenLabel: string | true
