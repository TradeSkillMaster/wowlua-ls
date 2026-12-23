---@diagnostic disable: create-global, shadowed-local, undefined-global, unused-function, unused-local
-- Test: annotation-driven type resolution
-- Tests @param, @return, @type, @class, @field, @alias, optional params

---@param name string
---@param count number
---@return boolean
function check(name, count)
--       ^ hover: (global) function check(name: string, count: number)  def: local
    return true
end

---@type string
local greeting = nil
--    ^ hover: (local) greeting: string  def: local

---@param x number
---@param y number
---@return number
local function add(x, y)
    return x + y
end

local result = add(1, 2)
--    ^ hover: (local) result: number  def: local
local ok = check("hi", 5)
--    ^ hover: (local) ok: boolean  def: local

---@class Widget
---@field width number

---@class Frame : Widget
---@field name string
---@field visible boolean

---@alias Anchor "TOPLEFT" | "TOP" | "TOPRIGHT"

-- Multi-line alias with ---| continuation (string literal variants)
---@alias ButtonStyle
---|'"PRIMARY"' # The primary button style
---|'"SECONDARY"'
---|'"TERTIARY"'

---@param style ButtonStyle
local function setStyle(style)
--                      ^ hover: (param) style: ButtonStyle
end

-- Multi-line alias with base type and ---| continuation
---@alias UnitId string
---|"player"
---|"target"
---|"focus"

---@param unit UnitId
local function getUnit(unit)
--                     ^ hover: (param) unit: UnitId
end

-- Multi-line alias whose first member carries the LuaCATS default-value marker
-- (`---|>"..."`); the `>` must be stripped so the default value is included.
---@alias GcOption
---|>"collect"
---| "stop"
---| "count"

---@param opt GcOption
local function gcCall(opt)
--                    ^ hover: (param) opt: GcOption
end

-- String literal aliases with pipe characters inside the strings (WoW color codes)
---@alias StateText "|cff00ff88RUNNING|r" | "|cff0088ffPAUSED|r" | "|cffffff00FINISHED|r"

---@class StateHolder
---@field stateText StateText

---@param holder StateHolder
local function checkState(holder)
    print(holder.stateText)
--               ^ hover: (field) stateText: "|cff00ff88RUNNING|r" | "|cff0088ffPAUSED|r" | "|cffffff00FINISHED|r"
end

-- Pipe characters in string literals used directly in @param (extract_type_prefix path)
---@param status "|cff00ff88ON|r" | "|cffff0000OFF|r" Description of status
local function setStatus(status)
--                       ^ hover: (param) status: "|cff00ff88ON|r" | "|cffff0000OFF|r"
end

-- String literal union types without spaces around pipe, followed by description text
---@param recordType "sale"|"buy" The record type
---@param flags 'OUTLINE'|'THICK'|'MONOCHROME' A set of flags
---@param mode number|"AUTO" The width mode
local function filterByType(recordType, flags, mode)
--                          ^ hover: (param) recordType: "sale" | "buy"
--                                      ^ hover: (param) flags: 'OUTLINE' | 'THICK' | 'MONOCHROME'
--                                               ^ hover: (param) mode: number | "AUTO"
end

-- String literal containing pipe before closing quote (pipe inside string, not a union separator)
---@param code "foo|"|"bar|" A color code
local function setCode(code)
--                     ^ hover: (param) code: "foo|" | "bar|"
end

-- Consecutive @alias declarations (no blank line between them)
---@alias PrepareFunc fun(link: string, qty: number): boolean
---@alias PopulateFunc fun(link: string, tooltip: string)

---@param prepFunc PrepareFunc The prepare function
---@param popFunc PopulateFunc The populate function
local function loadTooltip(prepFunc, popFunc)
--                         ^ hover: (param) prepFunc: PrepareFunc\n  = fun(link: string, qty: number): boolean
--                                    ^ hover: (param) popFunc: PopulateFunc\n  = fun(link: string, tooltip: string)
end

-- Alias hover expands function signature (previously showed "function")
local prepVar ---@type PrepareFunc
--                      ^ hover: (alias) PrepareFunc = fun(link: string, qty: number): boolean

-- Regression: a bare forward-declared local must NOT absorb a `---@type` on the
-- *next* line — that annotation belongs to the following declaration. The parser
-- folds the leading comment into the bare-local node as trailing trivia, which
-- previously mis-typed `bareForward` as `table<number, number>?`.
local bareForward
--    ^ hover: (local) bareForward: ?
---@type table<number, number>?
local afterBare
--    ^ hover: (local) afterBare: table<number, number>?

-- ...but a genuine *same-line* trailing `---@type` still applies, even when the
-- next statement's leading annotation block is folded into this node right after
-- it. `sameLineTyped` keeps its own `string`; `blockTyped` gets `boolean`.
local sameLineTyped ---@type string
--    ^ hover: (local) sameLineTyped: string
---@type boolean
local blockTyped
--    ^ hover: (local) blockTyped: boolean

-- Field hover with function-typed alias expands signature
---@class AliasFieldHost
---@field _iter PrepareFunc!
local AliasFieldHost = {}

function AliasFieldHost:UseIter()
    print(self._iter)
--             ^ hover: (field) function AliasFieldHost._iter(link: string, qty: number)\n-> boolean
end

-- Field whose type is a container of a function-typed alias: indexing the array
-- (or looking up the map) must yield the element's full signature, not `function`.
---@class AliasContainerHost
---@field iters PrepareFunc[]
---@field byName table<string, PrepareFunc>
local AliasContainerHost = {}

function AliasContainerHost:UseContainers()
    local fromArr = self.iters[1]
--        ^ hover: (local) function fromArr(link: string, qty: number)\n-> boolean
    local fromMap = self.byName.go
--        ^ hover: (local) function fromMap(link: string, qty: number)\n-> boolean
    return fromArr, fromMap
end

-- Chained alias expansion: A -> B -> fun(...)
---@alias ChainedPrepareFunc PrepareFunc
local chainedVar ---@type ChainedPrepareFunc
--                        ^ hover: (alias) ChainedPrepareFunc = fun(link: string, qty: number): boolean

-- Function-typed alias propagates through variable-to-variable assignment
---@type PrepareFunc
local prepOriginal
--    ^ hover: (local) function prepOriginal(link: string, qty: number)\n-> boolean

local prepCopied = prepOriginal
--    ^ hover: (local) function prepCopied(link: string, qty: number)\n-> boolean

prepCopied("item:1234", 5)
--           ^ sig: fun(link: string, qty: number): boolean

-- Type-mismatch fires when the propagated variable is called with wrong arg types
prepCopied(42, "oops")
--         ^ diag: type-mismatch
--             ^ diag: type-mismatch

-- Chained alias propagation: A -> B -> fun(...) also survives assignment
---@type ChainedPrepareFunc
local chainOriginal
local chainCopied = chainOriginal
--    ^ hover: (local) function chainCopied(link: string, qty: number)\n-> boolean

-- Go-to-definition on alias type names in annotations
---@alias AliasDefTestType number | string
---@param val AliasDefTestType
--            ^ def: local
local function useAliasDefTest(val) end

---@class MyAddon
---@field version string
local MyAddon = {}
--    ^ hover: (local) MyAddon: MyAddon {  def: local

---@param point Anchor
function MyAddon:SetPosition(point)
--                           ^ hover: (param) point: Anchor
end

-- Alias in function signature (hovering function name should show alias, not expanded union)
---@param style ButtonStyle
---@param anchor Anchor
---@return boolean
local function configWidget(style, anchor)
--             ^ hover: (local) function configWidget(style: ButtonStyle, anchor: Anchor)
    return true
end

-- Alias combined with other types in @param
---@param value? ButtonStyle|number
local function setMixed(value)
--                      ^ hover: (param) value: ButtonStyle | number?
end

---@type Frame
local f = nil
--    ^ hover: (local) f: Frame {  def: local

-- Go-to-definition on @class field annotations
local _fn = f.name
--            ^ hover: (field) name: string  def: local
local _fw = f.width
--            ^ hover: (field) width: number  def: local

-- Regression: go-to-definition on @field prefers the annotation over the assignment expr
---@class FieldDefTarget
---@field pool Widget
local fieldDefTarget = {} ---@diagnostic disable-line: assign-type-mismatch, missing-fields
---@type Widget
fieldDefTarget.pool = nil ---@diagnostic disable-line: assign-type-mismatch
local _fdp = fieldDefTarget.pool
--                          ^ hover: (field) pool: Widget  def: local

-- Same regression without imperative assignment: def_range unambiguously from @field
---@class FieldDefClean
---@field tag string
local fieldDefClean = {} ---@diagnostic disable-line: assign-type-mismatch, missing-fields
local _fdc = fieldDefClean.tag
--                         ^ hover: (field) tag: string  def: local

---@param name? string
---@return number numSites
function optionalTest(name)
    return 1
end

local optResult = optionalTest("hi")
--    ^ hover: (local) optResult: number  def: local

-- String literal union in @param (displayed as literals, not collapsed to string)
---@param event "OnClick" | "OnEnter"
---@param handler function
local function setHandler(event, handler)
--                        ^ hover: (param) event: "OnClick" | "OnEnter"
end

-- Table constructor field hover
local config = {
	label = "hello",
--  ^ hover: (field) label: string
	count = 42,
--  ^ hover: (field) count: number
	active = false,
--  ^ hover: (field) active: boolean
	items = {},
--  ^ hover: (field) items: table
	names = {}, ---@type string[]
--  ^ hover: (field) names: string[]
}
local cfgNames = config.names
--                       ^ hover: (field) names: string[]

function load()
	config.active = true
end
local cfgActive = config.active
--                        ^ hover: (field) active: boolean

-- ── Bracket index + method call chains ──────────────────────────────────────

---@class Animal
---@field sound string
---@field speak fun(self: Animal): string
local _animalClass = {} -- separate @class from @type below

---@type table<string, Animal>
local animals = {}
--      ^ hover: (local) animals: table<string, Animal>

local dog = animals["dog"]
--    ^ hover: (local) dog: Animal {

dog:speak()
--   ^ hover: (method) function Animal:speak()

-- Bracket index followed by field access: tbl[key].field
local dogSound = animals["dog"].sound
--       ^ hover: (local) dogSound: string  def: local

-- Dot access on a string-keyed map resolves the value type, like bracket access
local dogByDot = animals.dog
--    ^ hover: (local) dogByDot: Animal {

---@class Registry
---@field items table<number, Animal>
local _registryClass = {} -- separate @class from @type below

---@type Registry
local registry = {}
local item = registry.items["cat"]
--    ^ hover: (local) item: Animal {
item:speak()
--    ^ hover: (method) function Animal:speak()

-- Bracket index on @field table<K,V> with numeric key
local numItem = registry.items[1]
--    ^ hover: (local) numItem: Animal {

-- Bracket index on @field table<K,V> through intermediate local
local regItems = registry.items
--    ^ hover: (local) regItems: table<number, Animal>
local numItem2 = regItems[1]
--    ^ hover: (local) numItem2: Animal {

-- @field table<K,V> inside a colon method
---@class ItemStore
---@field pool table<number, Animal>
local _itemStoreClass = {}

---@type ItemStore
local store = {}

function _itemStoreClass:GetItem(idx)
    return self.pool[idx]
    --          ^ hover: (field) pool: table<number, Animal>
end

local si = store:GetItem(1)
--    ^ hover: (local) si: Animal {

-- ── @class : table<K,V> — class inheriting dictionary key/value types ──────

---@class AnimalMap : table<string, Animal>
---@field count number

---@type AnimalMap
local animalMap = {}
--      ^ hover: (local) animalMap: AnimalMap {

local amAnimal = animalMap["dog"]
--     ^ hover: (local) amAnimal: Animal {

local amCount = animalMap.count
--     ^ hover: (local) amCount: number

-- Multiple parents: named class + table<K,V>
---@class ScoreBase
---@field label string

---@class ScoreMap : ScoreBase, table<string, number>

---@type ScoreMap
local scores = {}
local scoreLabel = scores.label
--     ^ hover: (local) scoreLabel: string
local scoreVal = scores["math"]
--     ^ hover: (local) scoreVal: number

-- Transitive key_type/value_type through class chains
---@class DerivedScoreMap : ScoreMap
---@field extra boolean

---@type DerivedScoreMap
local derivedScores = {}
local derivedVal = derivedScores["physics"]
--     ^ hover: (local) derivedVal: number

-- Intersection syntax in parent position: @class Foo : Bar & Baz
---@class MixinA
---@field alpha number

---@class MixinB
---@field beta string

---@class Combined : MixinA & MixinB
---@field gamma boolean

---@type Combined
local combined = {}
local cAlpha = combined.alpha
--     ^ hover: (local) cAlpha: number
local cBeta = combined.beta
--     ^ hover: (local) cBeta: string
local cGamma = combined.gamma
--      ^ hover: (local) cGamma: boolean

-- Mixed comma and & syntax: @class Foo : A & B, C
---@class MixinC
---@field delta number

---@class TripleMix : MixinA & MixinB, MixinC

---@type TripleMix
local triple = {}
local tAlpha = triple.alpha
--     ^ hover: (local) tAlpha: number
local tBeta = triple.beta
--     ^ hover: (local) tBeta: string
local tDelta = triple.delta
--     ^ hover: (local) tDelta: number

-- Chained method calls: return type of method should resolve for next link in chain
---@class Builder
---@field name string
local _builderClass = {}

---@param val string
---@return Builder
function _builderClass:setName(val)
-- ^ diag: return-self-class-name
    self.name = val
    return self
end

---@param val number
---@return Builder
function _builderClass:setCount(val)
-- ^ diag: return-self-class-name
    return self
end

---@type Builder
local builder = {}
builder:setName("hi")
--       ^ hover: (method) function Builder:setName(val: string)  def: local
builder:setName("hi"):setCount(1)
--                     ^ hover: (method) function Builder:setCount(val: number)  def: local

-- Triple-chained method call
builder:setName("a"):setCount(1):setName("b")
--                                ^ hover: (method) function Builder:setName(val: string)  def: local

-- Hover on first method in a chain (receiver is plain identifier)
builder:setName("a"):setCount(1)
--       ^ hover: (method) function Builder:setName(val: string)  def: local

-- Definition on chained method
builder:setName("hi"):setCount(1)
--                     ^ def: local

-- Dot-call returning class, then chained colon method
---@class Factory
local _factoryClass = {}

---@param name string
---@return Builder
function _factoryClass.create(name)
    return {}
    -- ^ diag: return-mismatch
end

---@type Factory
local factory = {}
factory.create("x"):setName("hi")
--                   ^ hover: (method) function Builder:setName(val: string)  def: local

-- Chained after dot-call with deeper dot path
---@class Namespace
---@field factory Factory
local _nsClass = {}

---@type Namespace
local ns = {}
ns.factory.create("x"):setName("hi")
--                       ^ hover: (method) function Builder:setName(val: string)  def: local

-- No false undefined-global on chained methods after a call
factory.create("x"):setName("hi"):setCount(1)
--                                 ^ hover: (method) function Builder:setCount(val: number)

-- Chained calls on fun() field annotations (fields declared as fun(...): Class)
---@class ChainableWidget
---@field AddDep fun(self: ChainableWidget, name: string): ChainableWidget

---@class WidgetFactory
---@field NewComponent fun(name: string): ChainableWidget

---@type WidgetFactory
local widgetFactory = {}
local comp = widgetFactory.NewComponent("svc")
--    ^ hover: (local) comp: ChainableWidget {
local comp2 = widgetFactory.NewComponent("svc"):AddDep("a"):AddDep("b")
--    ^ hover: (local) comp2: ChainableWidget {

-- ── Inline @type on field assignments ─────────────────────────────────────

local myObj = {}
myObj.items = {} ---@type string[]
myObj.lookup = {} ---@type table<string, number>

local mi = myObj.items
--                ^ hover: (field) items: string[]
local ml = myObj.lookup
--                ^ hover: (field) lookup: table<string, number>
--    ^ hover: (local) ml: table<string, number>

-- Inline @type on @class field assignments should not trigger inject-field
---@class InlineTypeClass
---@field name string
local _itc = {}
_itc.data = {} ---@type table<string, number>

-- Inline @type with unresolvable class name should fall back to expression type
-- and emit undefined-doc-name diagnostic
local _iuf = {}
_iuf.data = {} ---@type NonExistentClass<string, number>
--      ^ hover: (field) data: table  diag: undefined-doc-name
_iuf.data2 = {} ---@type NonExistentClass
--       ^ hover: (field) data2: table  diag: undefined-doc-name

-- {[K]: V} syntax resolves to table<K, V> (map type)
local mapObj = {}
mapObj.scores = {} ---@type {[string]: number}
--     ^ hover: (field) scores: table<string, number>
mapObj.scores["hello"] = 42

-- Inline ---@type inside table constructor braces used as field value
local tcObj = {
    byName = { ---@type table<string, number[]>
        foo = {},
        bar = {},
    },
}
local _tcKey = "foo"
local _tcVal = tcObj.byName[_tcKey]
--     ^ hover: (local) _tcVal: number[]
local _tcFbs = tcObj.byName
--     ^ hover: (local) _tcFbs: table<string, number[]>

-- {[K]: V} in parameterized alias
---@alias IndexedMap<K,V> V[]&{[K]: V}
---@param m IndexedMap<string, number>
local function useIndexedMap(m)
--                           ^ hover: (param) m: number[] & table<string, number>  def: local
    local _bracketVal = m["key"]
    --    ^ hover: (local) _bracketVal: number
end

-- {[K]: V} with additional named fields
---@type {[string]: number, count: number}
local _mixedTable = {}
--    ^ hover: (local) _mixedTable: table<string, number> {\n  count: number\n}

-- Intersection hover: two named classes expand fields vertically
---@class IHoverA
---@field alpha number
---@class IHoverB
---@field beta string
---@type IHoverA & IHoverB
local _iHoverAB = {}
--    ^ hover: (local) _iHoverAB: IHoverA & IHoverB {\n  alpha: number,\n  beta: string\n}

-- Intersection hover: no fields stays compact
---@class IHoverEmpty1
---@class IHoverEmpty2
---@type IHoverEmpty1 & IHoverEmpty2
local _iHoverEmpty = {}
--    ^ hover: (local) _iHoverEmpty: IHoverEmpty1 & IHoverEmpty2

-- Intersection hover: parent class dedup (MixinChild inherits ParentBase)
---@class IHoverParent
---@field parentField number
---@class IHoverChild : IHoverParent
---@field childField string
---@type IHoverParent & IHoverChild
local _iHoverDedup = {}
--    ^ hover: (local) _iHoverDedup: IHoverChild {\n  childField: string,\n  parentField: number\n}

-- Intersection hover: members that read the same show once
---@type IHoverEmpty1 & table & table
local _iHoverRepeat = {}
--    ^ hover: (local) _iHoverRepeat: IHoverEmpty1 & table

-- A field read through an intersection whose members type it as a class and as a
-- subclass of it (or the class itself) joined with more is the subclass with the
-- rest, not a union of the two
---@class IxPart
---@field size number
---@class IxButtonPart : IxPart
---@field label string
---@class IxOtherPart
---@field color string
---@class IxHolder
---@field part IxPart & {owner: IxHolder}
---@class IxButtonHolder
---@field part IxButtonPart
---@class IxSameHolder
---@field part IxPart
---@class IxTaggedHolder
---@field part IxButtonPart & {tag: string}
---@class IxOtherHolder
---@field part IxOtherPart

---@param p IxButtonPart
local function ixTakesButtonPart(p) end
---@param p IxPart
local function ixTakesPart(p) end

-- A subclass takes the rest of the class's intersection
---@type IxButtonHolder & IxHolder
local ixButton = {}
local ixButtonLabel = ixButton.part.label
--    ^ hover: (local) ixButtonLabel: string
local ixButtonOwner = ixButton.part.owner
--    ^ hover: (local) ixButtonOwner: IxHolder
ixTakesButtonPart(ixButton.part)

-- So does the class itself
---@type IxSameHolder & IxHolder
local ixSame = {}
local ixSameOwner = ixSame.part.owner
--    ^ hover: (local) ixSameOwner: IxHolder
local ixSameSize = ixSame.part.size
--    ^ hover: (local) ixSameSize: number
ixTakesPart(ixSame.part)

-- A class gives way to a subclass inside the other member's intersection
---@type IxSameHolder & IxTaggedHolder
local ixTagged = {}
local ixTaggedTag = ixTagged.part.tag
--    ^ hover: (local) ixTaggedTag: string
ixTakesButtonPart(ixTagged.part)

-- Unrelated classes stay a union
---@type IxOtherHolder & IxHolder
local ixOther = {}
ixTakesButtonPart(ixOther.part)
--                ^ diag: type-mismatch

-- Inline @type inside table constructor opening brace: { ---@type Foo ... }
---@class InlineTCType
---@field name string
---@field count number
local _ittc = { ---@type InlineTCType
--    ^ hover: (local) _ittc: InlineTCType
    name = "test",
    count = 1,
}

-- Inline function expression lowering
---@param callback fun(name: string, id: number)
local function Register(callback)
--                      ^ hover: (param) function callback(name: string, id: number)
end

Register(function(name, id)
    local n = name
--        ^ hover: (local) n: string
    local i = id
--        ^ hover: (local) i: number
end)

-- Inline function assigned to a local variable
local myCallback = function(a, b)
--    ^ hover: (local) function myCallback(a, b)
    return a
end

-- Inline function without type propagation (no annotation on callee)
local function run(fn)
end

run(function(x)
    local v = x
--        ^ hover: (local) v: ?
end)

-- Inline function return type propagation
---@param callback fun(name: string): boolean
local function OnEvent(callback)
--                     ^ hover: (param) function callback(name: string)\n-> boolean
end

OnEvent(function(name)
    local n = name
--        ^ hover: (local) n: string
    return true
end)

-- Return type mismatch in inline function
OnEvent(function(name)
    return 42
--         ^ diag: return-mismatch
end)

-- Multiple return types in inline function
---@param handler fun(x: number): string, number
local function Process(handler)
end

Process(function(x)
    return "hello", x
end)

Process(function(x)
    return true, "bad"
--         ^ diag: return-mismatch
end)

-- Inline function with explicit void return type (should warn on return values)
---@param callback fun(x: number)
local function NoReturn(callback)
end

NoReturn(function(x)
    return 42
--         ^ diag: redundant-return-value
end)

-- Inline function with no fun() annotation (no return type info, no diagnostic)
local function Untyped(callback)
end

Untyped(function(x)
    return 42
end)

-- Inline function parameter types propagated through function alias
---@alias commHandler fun(prefix: string, sender: string, data: string)
---@param prefix string
---@param func commHandler
local function RegisterHandler(prefix, func) end

RegisterHandler("test", function(prefix, sender, data)
    local p = prefix
--        ^ hover: (local) p: string
    local s = sender
--        ^ hover: (local) s: string
    local d = data
--        ^ hover: (local) d: string
end)

-- Repeated `_` params: each occurrence is typed from its own position, and `_`
-- in the body is the last one
---@param cb fun(unit: string, count: number, ok: boolean, extra: table)
local function RegisterRepeated(cb) end

RegisterRepeated(function(_, _, _, extra)
--                        ^ hover: (param) _: string
--                           ^ hover: (param) _: number
--                              ^ hover: (param) _: boolean
    local last = _
--        ^ hover: (local) last: boolean
end)

-- `@param` on a repeated name annotates its first occurrence
---@param _ string
local function firstAnnotated(_, _) end
--                            ^ hover: (param) _: string
--                               ^ hover: (param) _: ?
firstAnnotated(1,
--             ^ diag: type-mismatch  sig: fun(_: string, _)
    2)

-- ── Bracket indexing on annotated array types ───────────────────────────────

local name = config.names[1]
--    ^ hover: (local) name: string

---@type number[]
---@diagnostic disable-next-line: redefined-local
local scores = {100, 95, 80}
local firstScore = scores[1]
--    ^ hover: (local) firstScore: number

---@type Animal[]
local pets = {}
local firstPet = pets[1]
--    ^ hover: (local) firstPet: Animal {

-- @field with array type on a class
---@class Inventory
---@field slots string[]
local _inventoryClass = {}

---@type Inventory
local inv = {}
local slot = inv.slots[1]
--    ^ hover: (local) slot: string

-- NOTE: getScores()[1] where @return number[] requires "dot/bracket access
-- on function call return values" (PLAN item) — not yet implemented.

-- Method calls on table fields holding @class types
---@class SvcRegistry
---@field services table
local _svcRegistry = {}

---@class MyService262
local _myService262 = {}
---@return string
function _myService262:GetName()
    return "svc"
end

---@type SvcRegistry
---@diagnostic disable-next-line: assign-type-mismatch, redefined-local
local registry = {}
---@type MyService262
registry.main = _myService262

registry.main:GetName()
--             ^ hover: (method) function MyService262:GetName()  def: local

-- Hover on function parameters in definition (including method params)
---@param x number
---@param y string
function globalParamTest(x, y)
--                       ^ hover: (param) x: number  def: local
    return x
end

local paramObj = {}
---@param name string
function paramObj:methodParamTest(name)
--                                ^ hover: (param) name: string  def: local
    return name
end

-- @param with trailing description text
---@param id number The unique identifier
---@param label string The display label
local function paramWithDesc(id, label)
--                           ^ hover: (param) id: number  def: local
    return id
end

-- ── Call expression fixpoint resolution ────────────────────────────────────

-- Type propagation through inline function params should resolve
-- symbols inside the callback that depend on those params
---@param cb fun(val: number)
local function withNumber(cb)
end

---@param x number
---@return string
local function numToStr(x)
    return tostring(x)
end

withNumber(function(val)
    local s = numToStr(val)
--        ^ hover: (local) s: string
end)

-- Call expression fixpoint: standalone call inside callback should resolve
-- after the outer call propagates param types.
-- When val is known as number, passing it to expectString should produce
-- a type-mismatch diagnostic.
---@param s string
local function expectString(s) end

---@param cb fun(val: number)
local function withNum2(cb) end

withNum2(function(val)
    expectString(val)
--               ^ diag: type-mismatch
end)

-- ═══════════════════════════════════════════════════════════════════════
-- Index signature on @class: @field [string] Type
-- Used for enum pattern: defclass inherits value type for absorbed fields
-- ═══════════════════════════════════════════════════════════════════════

---@class TestEnumObject
---@field [string] TestEnumValue
---@field HasValue fun(self: TestEnumObject, value: TestEnumValue): boolean

---@class TestEnumValue
---@field GetType fun(self: TestEnumValue): TestEnumObject

---@generic T: TestEnumObject
---@defclass T: TestEnumObject
---@param name `T`
---@param values T
---@return T
local function TestEnumNew(name, values) return values end

---@return TestEnumValue
local function TestNewValue() return nil end
-- ^ diag: return-mismatch

local TEST_STATE = TestEnumNew("TEST_MY_STATE", {
    IDLE = TestNewValue(),
    STARTED = TestNewValue(),
    DONE = TestNewValue(),
})

local enumFieldVal = TEST_STATE.IDLE
--    ^ hover: (local) enumFieldVal: TestEnumValue  def: local

-- Nested enum pattern: table literal values that are themselves table constructors
-- should create sub-tables with fields typed from the index signature.
---@generic T: TestEnumObject
---@defclass T: TestEnumObject
---@param name `T`
---@param values T
---@return T
local function TestEnumNewNested(name, values) return values end

local TEST_NESTED = TestEnumNewNested("TEST_NESTED_ENUM", {
    SALE = {
        AUCTION = TestNewValue(),
        CRAFTING_ORDER = TestNewValue(),
    },
    BUY = {
        AUCTION = TestNewValue(),
    },
    FLAT = TestNewValue(),
})

local nestedGroup = TEST_NESTED.SALE
--    ^ hover: (local) nestedGroup: {  def: local
local nestedVal = TEST_NESTED.SALE.AUCTION
--    ^ hover: (local) nestedVal: TestEnumValue  def: local
local nestedVal2 = TEST_NESTED.BUY.AUCTION
--    ^ hover: (local) nestedVal2: TestEnumValue  def: local
local flatVal = TEST_NESTED.FLAT
--    ^ hover: (local) flatVal: TestEnumValue  def: local

-- Deep nested enum pattern (3+ levels): should resolve all intermediate sub-tables
local TEST_DEEP = TestEnumNewNested("TEST_DEEP_ENUM", {
    RESULT = {
        INVALID = {
            ITEM_GROUP = {
                POST_CAP = TestNewValue(),
                LOW_PRICE = TestNewValue(),
            },
            VENDOR = TestNewValue(),
        },
        VALID = TestNewValue(),
    },
    FLAT = TestNewValue(),
})

local deepLevel1 = TEST_DEEP.RESULT
--    ^ hover: (local) deepLevel1: {  def: local
local deepLevel2 = TEST_DEEP.RESULT.INVALID
--    ^ hover: (local) deepLevel2: {  def: local
local deepLevel3 = TEST_DEEP.RESULT.INVALID.ITEM_GROUP
--    ^ hover: (local) deepLevel3: {  def: local
local deepLevel4 = TEST_DEEP.RESULT.INVALID.ITEM_GROUP.POST_CAP
--    ^ hover: (local) deepLevel4: TestEnumValue  def: local
local deepLevel4b = TEST_DEEP.RESULT.INVALID.ITEM_GROUP.LOW_PRICE
--    ^ hover: (local) deepLevel4b: TestEnumValue  def: local
local deepLevel2b = TEST_DEEP.RESULT.INVALID.VENDOR
--    ^ hover: (local) deepLevel2b: TestEnumValue  def: local
local deepLevel1b = TEST_DEEP.RESULT.VALID
--    ^ hover: (local) deepLevel1b: TestEnumValue  def: local
local deepFlat = TEST_DEEP.FLAT
--    ^ hover: (local) deepFlat: TestEnumValue  def: local

-- Completion tests: dot access on @class tables should return fields
---@type Frame
local myFrame = {}
myFrame.
--      ^ comp: name, visible, width

-- A statement being typed reads the version later loop iterations carry in.
---@class LoopCarried
---@field label string

---@return LoopCarried
local function makeLoopCarried() return { label = "" } end

local carried = nil
for i = 1, 3 do
    if i == 1 then
        carried = makeLoopCarried()
    elseif carried then
        carried.
--      ^ hover: (local) carried: LoopCarried {\n  label: string\n}
--              ^ comp: label
    end
end

-- Completion tests: multi-line method chain (whitespace before colon)
factory.create("x")
    :setName("hi")
    :s
--   ^ comp: setCount, setName  diag: undefined-field

-- ── Return annotation should not be polluted by body return statements ──────
---@param x number?
---@return number?
local function maybeDouble(x)
--                ^ hover: (local) function maybeDouble(x: number?)\n-> number?  def: local
    if not x then
        return nil
    end
    if x > 100 then
        return nil
    end
    return x * 2
end

-- ── @type fun() should show full signature ────────────────────────────────
---@type fun(x: number): boolean
local checkFn = nil
--    ^ hover: (local) function checkFn(x: number)\n-> boolean  def: local

-- ── @param descriptions should not break hover type_str ──────────────────
---A function with param descriptions
---@param cb fun(event: string, data: number): boolean The callback to invoke
---@param filter? string An optional filter string
---@return boolean
function withDescs(cb, filter)
--       ^ hover: (global) function withDescs(\n  cb: fun(event: string, data: number): boolean,\n  filter?: string\n)\n  -> boolean  def: local
    return true
end

-- The LuaCATS `#` / `@` description markers aren't shown as part of the description.
---@param a number # The first value
function withHashDesc(a) end
--       ^ doc: @*param* `a` — The first value
---@param b number @ The second value
function withAtDesc(b) end
--       ^ doc: @*param* `b` — The second value

-- ── Built-in types: userdata and thread ──────────────────────────────────
---@param ud userdata
---@param co thread
---@return userdata
function acceptBuiltins(ud, co)
--       ^ hover: (global) function acceptBuiltins(ud: userdata, co: thread)  def: local
    return ud
end

---@type userdata
local myUserdata = nil
--    ^ hover: (local) myUserdata: userdata  def: local

---@type thread
local myThread = nil
--    ^ hover: (local) myThread: thread  def: local

---@class UserdataHolder
---@field data userdata
local _userdataHolder = {}

---@type UserdataHolder
local holder = {}
local hdata = holder.data
--    ^ hover: (local) hdata: userdata  def: local

-- Regression: table|string union must preserve string member at declaration
-- even when an early-exit type guard strips string in the same scope.
---@param x table|string
local function tableOrString(x)
    --                       ^ hover: (param) x: table | string
    if type(x) == "string" then
        return
    end
end

-- Regression: @type annotation on table constructor field enables
-- completions, hover, and go-to-definition through field access chains.

---@class TypedFieldTestClass
---@field x number
---@field y number

local typedFieldHolder = {
    inner = {}, ---@type TypedFieldTestClass
}
typedFieldHolder.inner.x = 10
--               ^ hover: (field) inner: TypedFieldTestClass  def: local
--                     ^ hover: (field) x: number

---@class CompletionTestClass
---@field a number
---@field b string

---@type CompletionTestClass
local completionDirect = nil
completionDirect.a = 10
--               ^ comp: a, b

-- Completion: chained dot.colon access resolves through field types
---@class CompChainInner
---@field doStuff fun(self: CompChainInner)
---@field value number
local CompChainInner = {}

local compHolder = {
    ---@type CompChainInner
    inner = nil,
}

---@diagnostic disable-next-line: undefined-field
compHolder.inner:d
--               ^ comp: doStuff

-- Regression: comment lines between an entry's `---@type` and the entry (the
-- `---@diagnostic` a typed entry often needs) don't hide the type. A blank line
-- still detaches it, and a trailing `---@type` on an earlier entry's line stays
-- with that entry.
---@class InterposedSettings
---@field scale number

local interposedHolder = {
    ---@type InterposedSettings
    ---@diagnostic disable-next-line: missing-fields
    settings = {},
    ---@type InterposedSettings
    -- a plain comment
    other = {},
    plain = {}, ---@type InterposedSettings
    -- a plain comment
    untyped = {},
    ---@type InterposedSettings
    --commentedOut = {},

    retries = 5,
    ---@type InterposedSettings

    detached = {},
}
local _interposedScale = interposedHolder.settings.scale
--                                        ^ hover: (field) settings: InterposedSettings
--                                                 ^ hover: (field) scale: number
local _interposedOther = interposedHolder.other
--                                        ^ hover: (field) other: InterposedSettings
local _interposedUntyped = interposedHolder.untyped
--                                          ^ hover: (field) untyped: table
local _interposedRetries = interposedHolder.retries + 1
--    ^ hover: (local) _interposedRetries: number
local _interposedDetached = interposedHolder.detached
--                                           ^ hover: (field) detached: table

-- Regression: hover on class name in annotation shows class with fields
---@type TypedFieldTestClass
--       ^ hover: (class) TypedFieldTestClass {
local _typedFieldRef = nil

-- Regression: go-to-definition on class name in annotation
---@param p TypedFieldTestClass
--          ^ def: local
local function _useTypedField(p) end

-- ── Anonymous table literal types ──────────────────────────────────────────

-- Basic anonymous table literal in @param
---@param opts {name: string, count: number}
local function takesTableLiteral(opts)
    local n = opts.name
    --    ^ hover: (local) n: string
    local c = opts.count
    --    ^ hover: (local) c: number
end

-- Anonymous table literal in @alias (intersection with array)
---@alias EncodedData string[]&{compressed: boolean, encoding: string}

---@param value EncodedData
local function useEncodedData(value)
    local comp = value.compressed
    --    ^ hover: (local) comp: boolean
    local enc = value.encoding
    --    ^ hover: (local) enc: string
end

-- Anonymous table literal as @return type
---@return {x: number, y: number}
local function getPoint()
    return {x = 1, y = 2}
end

local pt = getPoint()
local px = pt.x
--    ^ hover: (local) px: number

-- Anonymous table literal in @type
---@type {enabled: boolean, label: string}
local anonTableTyped = {}
local anonEnabled = anonTableTyped.enabled
--    ^ hover: (local) anonEnabled: boolean

-- Anonymous table literal with optional field
---@param opts {name: string, verbose?: boolean}
local function withOptional(opts)
    local v = opts.verbose
    --    ^ hover: (local) v: boolean?
end

-- Intersection of named class with anonymous table literal in @param
---@class IntersBase
---@field id number

---@param x IntersBase & {extra: boolean, tag: string}
local function testIntersection(x)
    local iid = x.id
    --    ^ hover: (local) iid: number
    local iextra = x.extra
    --    ^ hover: (local) iextra: boolean
    local itag = x.tag
    --    ^ hover: (local) itag: string
end

-- A class instance passes for an anonymous table shape when it has the shape's
-- fields (own or inherited); an optional one may be absent
---@class ShapeTagged : IntersBase
---@field tag string

---@class ShapeExtra : ShapeTagged
---@field extra boolean

---@class ShapeWrongTag : IntersBase
---@field tag number

---@param x {id: number, tag: string}
local function needsTag(x) return x end

---@param x {id: number, tag?: string}
local function mayHaveTag(x) return x end

---@param tagged ShapeTagged
---@param extra ShapeExtra
---@param base IntersBase
---@param wrong ShapeWrongTag
local function passShapes(tagged, extra, base, wrong)
    needsTag(tagged)
    testIntersection(extra)
    testIntersection(tagged)
--                   ^ diag: type-mismatch
    mayHaveTag(tagged)
    mayHaveTag(base)
    needsTag(base)
--           ^ diag: type-mismatch
    mayHaveTag(wrong)
--             ^ diag: type-mismatch
end

-- Classes and shapes naming each other: a check that reaches itself holds, and a
-- field missing along the way still fails
---@class CycD
---@field f {x: CycD}

---@class CycC
---@field x {f: CycC}

---@class CycE
---@field f {x: CycE, n: number}

---@class CycF
---@field x {f: CycF}

---@param d {x: CycD}
local function takesCycD(d) return d end

---@param e {x: CycE}
local function takesCycE(e) return e end

---@param c CycC
---@param f CycF
local function passCycles(c, f)
    takesCycD(c)
    takesCycE(f)
--            ^ diag: type-mismatch
end

-- Regression: @type annotation on assignment should override inferred type
local SENTINEL_VAL = {}

---@type boolean
local typedOverride = SENTINEL_VAL
--    ^ hover: (local) typedOverride: boolean  def: local

---@type number
local typedOverride2 = "not a number"
--    ^ hover: (local) typedOverride2: number  def: local

-- @type on field assignment should be authoritative (inline form)
---@class TypeAnnotClass
local TypeAnnotClass = {}
function TypeAnnotClass:__init()
    self._ready = SENTINEL_VAL ---@type boolean
end
function TypeAnnotClass:SetReady(v)
    self._ready = v
end
local tac = TypeAnnotClass
local tacReady = tac._ready
--    ^ hover: (local) tacReady: boolean  def: local

-- @type constrains the declaration; reassignment uses actual RHS type
---@type number
local reassigned = "hello"
--    ^ hover: (local) reassigned: number  def: local
---@diagnostic disable-next-line: assign-type-mismatch
reassigned = true
local reassignedVal = reassigned
--    ^ hover: (local) reassignedVal: true  def: local

-- Parameterized alias: array element type
---@alias TestArray<T> T[]
--        ^ hover: (alias) TestArray<T> = T[]
---@param items TestArray<string>
local function useTestArray(items)
    local x = items[1]
    --    ^ hover: (local) x: string
end

-- Parameterized alias with colon syntax
---@alias TestArrayColon<T>: T[]
---@param items TestArrayColon<number>
local function useTestArrayColon(items)
    local y = items[1]
    --    ^ hover: (local) y: number
end

-- Parameterized alias with a constrained type param: the constraint is parsed
-- away so the param name is `T` (not `T: AliasAnimal`), the body still resolves,
-- and the constraint does not trigger a spurious undefined-doc-name.
---@class AliasAnimal
---@class AliasDog : AliasAnimal
---@alias ConstrainedWrap<T: AliasAnimal> { value: T }
--        ^ hover: (alias) ConstrainedWrap<T> = {value: T}
---@param w ConstrainedWrap<AliasDog>
local function useConstrainedWrap(w)
    return w.value
    --       ^ hover: (field) value: AliasDog
end

-- Parameterized alias: table<K,V> body
---@alias TestDict<K, V> table<K, V>
---@param d TestDict<string, number>
local function useTestDict(d)
--                         ^ hover: (param) d: table<string, number>  def: local
end

-- Regression: ---@type table<number, V> must not collapse to V[] (#11)
---@type table<number, boolean>
local numBoolMap = {}
--    ^ hover: (local) numBoolMap: table<number, boolean>

-- Non-parameterized alias with `<` in type body (regression: parser must not
-- treat the `<` in `table<...>` as alias type params)
---@alias MyCurveAlias table<number,number>
---@class MyCurveContainer
---@field curve MyCurveAlias

---@param c MyCurveContainer
local function useCurve(c)
    return c.curve
    --       ^ hover: (field) curve: table<number, number>
end

---@alias MyCallbackAlias fun(items: table<string,number>)
---@class MyCallbackContainer
---@field handler MyCallbackAlias

---@param c MyCallbackContainer
local function useCallbackField(c)
    return c.handler
    --       ^ hover: (field) function MyCallbackContainer.handler(items: table<string, number>)
end

-- Parameterized alias with a fun() body, instantiated from a generic class's
-- type parameter (the alias type param T binds to Box<T>'s T at the call site)
---@alias BoxMapFunc<T> fun(value: T): T

---@class Box<T>
---@field value T
local Box = {}

---@param mapFunc BoxMapFunc<T>
---@return T
function Box:MapValue(mapFunc)
    return mapFunc(self.value)
end

---@type Box<number>
local mappedBox = {}
local mappedResult = mappedBox:MapValue(function(v) return v + 1 end)
--    ^ hover: (local) mappedResult: number
--                                ^ hover: (method) function Box:MapValue(mapFunc: fun(value: number): number)
--                                               ^ hover: (param) v: number

-- ── Go-to-definition on class/alias names in annotations ────────────────────

-- @type ClassName: def: on the class name in the annotation
---@type MyAddon
--       ^ def: local
local _myAddonRef = nil

-- @param ClassName: def: on the class name (single-param function avoids block break)
---@param s ButtonStyle
--          ^ def: local
local function _useButtonStyle(s) end

-- @return ClassName: def: on the class name in @return
---@return Anchor
--         ^ def: local
local function _getAnchor() return "TOP" end

-- ── @see: cross-reference link in hover ─────────────────────────────────────

--- Does the thing.
---@see OtherThing
---@see https://example.com/docs
---@param input string
local function seeDocumented(input) return input end

seeDocumented("x")
-- ^ doc: @*see* OtherThing

seeDocumented("x")
-- ^ doc: @*see* https://example.com/docs

-- @see without preceding doc text still renders
---@see SomethingRelated
local function seeOnlyNoDoc() end

seeOnlyNoDoc()
-- ^ doc: @*see* SomethingRelated

-- @see on a @class — hovering the class name in an annotation shows it
---@class SeeTaggedClass
---@see RelatedThing
---@field name string

---@type SeeTaggedClass
--        ^ doc: @*see* RelatedThing
local _seeTagged = nil

-- ── Doc comments: class description, @field / @param / @return descriptions ──

--- A documented widget.
---@class DocWidget
---@field count number How many there are.
---@field label? string # The display label.
---@field onDone fun(ok: boolean) Called when finished.
---@field plain number
local DocWidget = {}

--- Runs the widget.
---@param times number How many times to run.
---@param tag? string
---@return boolean ok Whether it worked.
---@return string # The message.
function DocWidget:Run(times, tag)
    local _ = times
--            ^ doc: How many times to run.
    local _ = tag
--            ^ doc: !How many
    return times > 0, tag or ""
end

-- The class doc comment shows on the class name and on values of the class;
-- the class body lists each field's description as a trailing comment.
---@type DocWidget
--        ^ doc: A documented widget.
local docWidget = DocWidget
--    ^ doc: A documented widget.
--    ^ hover: (local) docWidget: DocWidget {\n  count: number, -- How many there are.\n  label: string?, -- The display label.\n  onDone: fun(ok: boolean), -- Called when finished.\n  plain: number,\n  Run: fun(self: DocWidget, times: number, tag?: string): boolean, string,\n  extra: number\n}

-- A field's description shows on its hover.
local _ = docWidget.count
--                  ^ doc: How many there are.
local _ = docWidget.label
--                  ^ doc: The display label.
docWidget.onDone(true)
--        ^ doc: Called when finished.
local _ = docWidget.plain
--                  ^ doc: !How many

-- Return descriptions follow the param descriptions, by name or position.
docWidget:Run(1)
--        ^ doc: @*param* `times` — How many times to run.
docWidget:Run(1)
--        ^ doc: @*return* `ok` — Whether it worked.
docWidget:Run(1)
--        ^ doc: @*return* — The message.

-- A redeclaration without a doc comment keeps the first declaration's.
---@class DocWidget
---@field extra number

---@type DocWidget
--        ^ doc: A documented widget.
local _docWidget2 = nil

-- A `---` comment trailing code on the line above isn't the class's doc.
local _docMax = 5 --- The retry limit.
---@class DocTrailingAbove
---@field n number

---@type DocTrailingAbove
--        ^ doc: !The retry limit.
local _docTrailing = nil

-- A dash-only banner line in a doc comment is dropped, not rendered as a rule.
-------------------------------------------
--- A bannered class.
-------------------------------------------
---@class DocBannered
---@field n number

---@type DocBannered
--        ^ doc: A bannered class.
--        ^ doc: !---
local _docBannered = nil

-- A banner line of four or more dashes separates parts of a file; it isn't the
-- doc comment of the declaration below it.
-------------------- Banner section --------------------
--- A class under a banner.
---@class BannerClass
local BannerClass = {}

---------------------------------------------------------
--- Formats a value.
function BannerClass.Format() end

---@type BannerClass
--        ^ doc: A class under a banner.
--        ^ doc: !Banner section
local _banner = nil
BannerClass.Format()
--          ^ doc: Formats a value.
--          ^ doc: !-----

-- ── Blank line separates annotation blocks ──────────────────────────────

---@class BlankLineSep
---@field name string

---@type BlankLineSep
local blsVar = nil
--    ^ hover: (local) blsVar: BlankLineSep {  def: local

---@class BlankLineSep2
---@field value number

---@type BlankLineSep2|nil
local blsVar2 = nil
--    ^ hover: (local) blsVar2: BlankLineSep2?  def: local

-- Return names on local functions
---@param slot number
---@return boolean hasItem
local function checkSlot(slot)
--               ^ hover: (local) function checkSlot(slot: number)\n  -> hasItem: boolean  def: local
    return true
end

---@param key string
---@return string name
---@return number count
local function lookupInfo(key)
--               ^ hover: (local) function lookupInfo(key: string)\n  -> name: string, count: number  def: local
    return "item", 5
end

-- Preceding-line @type on field assignment
local FieldTypeNs = {}
---@type string[]
FieldTypeNs.Items = {
--          ^ hover: (field) Items: string[]
    "a",
    "b",
}

-- Preceding-line @type on field assignment with non-table RHS
---@return number
local function getCount() return 1 end
---@type number
FieldTypeNs.Count = getCount()
--          ^ hover: (field) Count: number

-- Preceding-line @type only applies to first target in multi-assignment
---@type number
FieldTypeNs.First, FieldTypeNs.Second = 1, "hello"
--          ^ hover: (field) First: number
FieldTypeNs.Second
--          ^ hover: (field) Second: string

-- ── Integer-keyed anonymous table literal types ─────────────────────────────

-- Integer keys in anonymous table literal should produce named fields, not array type
---@alias TupleShape {[1]: string, [2]: number, [3]: number?, [4]: number?}

---@param t TupleShape
local function useTuple(t)
    local a = t[1]
    --    ^ hover: (local) a: string
    local b = t[2]
    --    ^ hover: (local) b: number
    local c = t[3]
    --    ^ hover: (local) c: number?
    local d = t[4]
    --    ^ hover: (local) d: number?
end

-- Inline anonymous table literal with integer keys in @param
---@param row {[1]: string, [2]: boolean}
local function useRow(row)
    local name = row[1]
    --    ^ hover: (local) name: string
    local flag = row[2]
    --    ^ hover: (local) flag: boolean
end

-- Integer-keyed table literal in @return type: a positional array literal
-- `{"hello", 42}` is `{[1]="hello", [2]=42}`, so it satisfies `{[1]: string, [2]: number}`.
---@return {[1]: string, [2]: number}
local function getPair()
    return {"hello", 42}
end
local pair = getPair()
local pairFirst = pair[1]
--    ^ hover: (local) pairFirst: string
local pairSecond = pair[2]
--    ^ hover: (local) pairSecond: number

-- Wrong element type against an integer-keyed table literal is still caught.
---@return {[1]: string, [2]: number}
local function getBadPair()
    return {"hello", "world"}
    -- ^ diag: return-mismatch
end

-- Nested array-of-struct against `{ [1]: { ... } }` (BlizzMove pattern):
-- an array containing one struct satisfies a single-element integer-keyed literal.
---@return nil | { [1]: { name: string, count: number } }
local function getNested()
    return {
        {
            ["name"] = "x",
            ["count"] = 1,
        },
    }
end
local nested = getNested()
--    ^ hover: (local) nested: {[1]: {count: number, name: string}}?

-- Regression: @class + @type on same variable — @type should win for the variable type.
---@class TokenSet
---@field gold string
---@field silver string
---@field copper string
---@type table<string, TokenSet>
local TOKEN_MAP = {}
--    ^ hover: (local) TOKEN_MAP: table<string, TokenSet>

-- Bracket access on named @class without table<K,V> should NOT produce
-- a union of all the class's field/method types.
---@class WidgetWithMethods
---@field width number
---@field height number
---@field resize fun(self: WidgetWithMethods, w: number, h: number)
---@field hide fun(self: WidgetWithMethods)

---@type WidgetWithMethods
local widget = {}
local dynField = widget[someKey]
--    ^ hover: (local) dynField: any

-- VarArgs type (`...?`) on named @param should be treated as optional any,
-- and should not trigger missing-parameter when omitted at call sites.
---@param prefix string
---@param text string
---@param callbackFn function?
---@param callbackArg ...?
function sendMsg(prefix, text, callbackFn, callbackArg) end
--       ^ hover: (global) function sendMsg(\nprefix: string,\ntext: string,\ncallbackFn: function?,\ncallbackArg: any?\n)

sendMsg("test", "hello")

-- Regression: table | SomeClass should collapse to bare table
---@class TableSubsume
---@type table | TableSubsume
local tableSubsumed
local _ = tableSubsumed
--        ^ hover: (local) tableSubsumed: table

-- Regression: @return Type1?, Type2? (LuaLS-style comma-separated multi-return on a
-- single line) should use the first return type (Type1?) from the annotation, not fall
-- back to the body-inferred type.
---@class CommaRetA
---@class CommaRetB

---@diagnostic disable-next-line: malformed-annotation
---@return CommaRetA?, CommaRetB?
local function commaRetFunc()
    ---@type CommaRetB?
    local b = nil
    return b ---@diagnostic disable-line: return-type-mismatch
end

local commaRetResult = commaRetFunc()
--    ^ hover: (local) commaRetResult: CommaRetA?  def: local

-- Test: duplicate table types in union should be deduplicated
---@class DedupTableHolder
---@field selected? table<string, true>
---@field unselected? table<string, true>

---@type DedupTableHolder
local dedupHolder = nil ---@diagnostic disable-line: assign-type-mismatch
local dedupTbl = dedupHolder.selected or dedupHolder.unselected
--    ^ hover: (local) dedupTbl: table<string, true>?

-- Regression: bracket index on plain (unparameterized) `table` should resolve to any, not nil
---@type table
local plainTable = {}
local plainVal = plainTable["key"]
--    ^ hover: (local) plainVal: any

-- Regression: bracket index on `table` inside a union should also resolve to any
---@type table | number
local plainUnionTable = {} ---@diagnostic disable-line: assign-type-mismatch
local plainUnionVal = plainUnionTable["key"]
--    ^ hover: (local) plainUnionVal: any

-- Test: duplicate nested array types in union should be deduplicated
---@class DedupNestedHolder
---@field a string[][]
---@field b string[][]
---@field c string[][]

---@type DedupNestedHolder
local dedupNested = nil ---@diagnostic disable-line: assign-type-mismatch
local dedupNestedTbl = dedupNested.a or dedupNested.b or dedupNested.c
--    ^ hover: (local) dedupNestedTbl: string[][]

-- Regression: `local X = {}` with `@class X` where a contiguous comment block
-- declares an EARLIER `@class` above it (no blank line separating them) must bind
-- the variable to the closest @class (X), not the first one in the block. Walking
-- the comment block backward used to overwrite the @class offset with the farthest
-- declaration, mismatching the resolved name and linking X to the wrong table.
---@class PriorClass
---@field priorField number
---@class OwnerClass
---@field ownedField PriorClass
local OwnerClass = {}

local ownerHover = OwnerClass
--    ^ hover: (local) ownerHover: OwnerClass {
local ownedHover = OwnerClass.ownedField
--    ^ hover: (local) ownedHover: PriorClass {

-- Same shape but the field is a table<K, V> whose value type is a @class — the
-- original report (Enum.MapID typed table<string, MapID> lost its type on assign).
---@class KeyedValue
---@field vfield number
---@class KeyedOwner
---@field mapping table<string, KeyedValue>
local KeyedOwner = {}

local keyedMap = KeyedOwner.mapping
--    ^ hover: (local) keyedMap: table<string, KeyedValue>

-- @alias with a trailing `# description` comment. The comment must be stripped
-- from the type body; otherwise it glues onto the type, the alias fails to
-- resolve, and is silently dropped from the registry — making every use site
-- false-positive as undefined-doc-name.
---@class FrameEntry
---@field name string
---@alias FrameTable table<string, FrameEntry> # Frame name as key
-- Alias whose body references the previous alias, also carrying a `# comment`.
---@alias AddonFrameTable table<string, FrameTable> # Addon name as key

---@param frames FrameTable
local function registerFrames(frames)
--                            ^ hover: (param) frames: FrameTable
end

---@param addonFrames AddonFrameTable
local function registerAddonFrames(addonFrames)
--                                 ^ hover: (param) addonFrames: AddonFrameTable
end

-- Same trailing-comment stripping for a string-union alias.
---@alias SaveStrategy "session"|"permanent"|"off" # how positions are saved
local strategyVar ---@type SaveStrategy
--                         ^ hover: (alias) SaveStrategy = "session" | "permanent" | "off"

-- The `@ description` marker (LuaCATS allows it alongside `#`) must be stripped
-- the same way, or the alias type fails to resolve and is dropped.
---@alias AtCommentedTable table<string, FrameEntry> @ frame name as key
---@param atFrames AtCommentedTable
local function registerAtFrames(atFrames)
--                              ^ hover: (param) atFrames: AtCommentedTable
end

-- ── Regression: @enum with variable (non-literal) member values ─────────────
-- Members whose value is a variable (not an inline literal) must still resolve
-- to the enum's value type, and the number/string kind must be classified from
-- the resolved variable types — not collapsed to `any`/defaulted to number.
local TIER_LFR = 1
local TIER_NORMAL = 2
local enumHost = {}
---@enum TumTier
enumHost.tiers = {
    lfr = TIER_LFR,
    normal = TIER_NORMAL,
}
local tierValue = enumHost.tiers.lfr
--    ^ hover: (local) tierValue: number  def: local

-- A string enum built from string-typed variables must classify as a String
-- enum, so passing a number where the enum type is expected is a type-mismatch.
local NAME_ALPHA = "alpha"
local enumHost2 = {}
---@enum VarKind
enumHost2.kinds = {
    alpha = NAME_ALPHA,
}
local kindValue = enumHost2.kinds.alpha
--    ^ hover: (local) kindValue: string  def: local

---@param k VarKind
local function useKind(k) end
useKind(2)
--      ^ diag: type-mismatch
useKind(enumHost2.kinds.alpha)

-- Same upgrade must apply to the canonical `---@enum X` + `local X = {...}`
-- local-declaration form (a different build_ir merge site than the field form).
local RANK_MEMBER = 1
local RANK_OFFICER = 2
---@enum GuildRank
local GuildRank = {
    member = RANK_MEMBER,
    officer = RANK_OFFICER,
}
local rankValue = GuildRank.member
--    ^ hover: (local) rankValue: number  def: local

-- ...and to a bare global `---@enum X` + `X = {...}` (a third merge site). Uses
-- string variables, so the enum must classify as String and reject a number.
local COLOR_RED = "red"
---@enum GlobalColorKind
GlobalColorKind = {
    red = COLOR_RED,
}
local colorValue = GlobalColorKind.red
--    ^ hover: (local) colorValue: string  def: local

---@param c GlobalColorKind
local function useColor(c) end
useColor(7)
--       ^ diag: type-mismatch
useColor(GlobalColorKind.red)

-- ── Regression: @class on a constructor with reference-valued fields ─────────
-- A `@class` attached to a table constructor whose field values are variable or
-- field references (not inline literals) must resolve those fields to their real
-- types in the class hover — not the scan-time `any` placeholder. Previously
-- only enum members got this constructor-expr upgrade (see the block above);
-- plain classes kept `any`, which then tainted every downstream field read.
---@enum ClassCtorHeader
local ClassCtorHeaders = {
    averageMs = "averageMs",
}
local CLASS_CTOR_DESC = -1
---@class ClassCtorDefaults
local classCtorDefaults = {
    enabled = true,
    sortColumn = ClassCtorHeaders.averageMs,
    sortOrder = CLASS_CTOR_DESC,
}
---@type ClassCtorDefaults
--       ^ hover: (class) ClassCtorDefaults {\n  enabled: boolean,\n  sortColumn: string,\n  sortOrder: number\n}
local classCtorRef = nil

-- The taint is cleared: reads of the reference-valued fields resolve concretely.
local ctorSort = classCtorDefaults.sortColumn
--    ^ hover: (local) ctorSort: string  def: local
local ctorOrder = classCtorDefaults.sortOrder
--    ^ hover: (local) ctorOrder: number  def: local

-- Negative control for the upgrade above: an explicit `@field x any` escape
-- hatch must NOT be narrowed to its constructor initializer. At merge time it is
-- structurally identical to a scan-inferred placeholder (annotation `Some(Any)`),
-- but the user deliberately chose `any` — so it stays `any` and remains callable
-- (no false-positive `cannot-call`). Only scan-synthesized placeholders (tracked
-- in `ctor_placeholder_fields`) get the constructor-expr upgrade.
---@class EscapeHatchClass
---@field payload any
local escapeHatch = { payload = "initial" }
local hatchPayload = escapeHatch.payload
--    ^ hover: (local) hatchPayload: any
-- `any` is callable — this must not emit cannot-call.
local function callHatch() return escapeHatch.payload() end

-- The same escape hatch written on the constructor entry itself.
---@class EntryEscapeHatch
local entryHatch = {
    ---@type any
    payload = { x = 1 },
}
local entryPayload = entryHatch.payload
--    ^ hover: (local) entryPayload: any

-- ── `self` in a @field type is the field's class ──────────────────────────
-- LuaLS parity: `self` in a `@field` type names the class the field belongs
-- to, as a param type, a return type, or nested in another type. `keyof self`
-- still resolves against the call receiver.
---@class SelfFieldData
---@field onUpdate fun(data: self): nil
---@field clone fun(): self
---@field peers self[]
---@field alpha number
---@field Get fun(self, key: keyof self): any
local SelfFieldData = {}
SelfFieldData.onUpdate(SelfFieldData)
SelfFieldData.onUpdate(1)
--                     ^ diag: type-mismatch
local selfFieldClone = SelfFieldData.clone()
--    ^ hover: (local) selfFieldClone: SelfFieldData
local selfFieldPeer = SelfFieldData.peers[1]
--    ^ hover: (local) selfFieldPeer: SelfFieldData
local selfFieldGet = SelfFieldData:Get("alpha")

---@class SelfFieldDerived : SelfFieldData
---@field beta string
local SelfFieldDerived = {}
local selfFieldGetDerived = SelfFieldDerived:Get("beta")

-- ── A `@class` constructor's functions are the class's methods ─────────────
---@class CtorMethods
local CtorMethods = {
    ---@return number
    Next = function(self) return 1 end,
    Label = function(self) return "x" end,
}
local ctorNext = CtorMethods:Next()
--    ^ hover: (local) ctorNext: number
local ctorLabel = CtorMethods:Label()
--    ^ hover: (local) ctorLabel: string

-- ── A `table<K, V>` field or class parent keeps a structured value type ───
---@alias NestedMapHandler fun(x: number): string
---@class NestedMapFields
---@field byId table<integer, integer[]>
---@field byName table<string, table<string, number>>
---@field handlers table<string, NestedMapHandler[]>
---@field checks table<string, (fun(y: string): boolean)[]>
---@type NestedMapFields
local nestedMapFields = {}
local nestedById = nestedMapFields.byId
--    ^ hover: (local) nestedById: table<number, number[]>
local nestedIdList = nestedMapFields.byId[1]
--    ^ hover: (local) nestedIdList: number[]
local nestedId = nestedMapFields.byId[1][1]
--    ^ hover: (local) nestedId: number
local nestedByName = nestedMapFields.byName
--    ^ hover: (local) nestedByName: table<string, table<string, number>>
local nestedHandled = nestedMapFields.handlers["a"][1](1)
--    ^ hover: (local) nestedHandled: string
local nestedChecked = nestedMapFields.checks["a"][1]("s")
--    ^ hover: (local) nestedChecked: boolean

---@class NestedMapParent : table<string, integer[]>
---@type NestedMapParent
local nestedMapParent = {}
local nestedParentList = nestedMapParent["a"]
--    ^ hover: (local) nestedParentList: number[]
local nestedParentId = nestedMapParent["a"][1]
--    ^ hover: (local) nestedParentId: number

-- An optional undefined type types its value `any`: calls don't mismatch it as
-- a `nil`, the annotation reports the type once.
---@diagnostic disable-next-line: undefined-doc-name
---@param w UndefinedCascadeType?
local function cascadeOptional(w) return w end
--             ^ hover: (local) function cascadeOptional(w: any?)
cascadeOptional(1)

-- A field and an alias typed by a missing type marked optional keep their place:
-- the field stays the class's, the alias stays registered.
---@class CascadeHolder
---@diagnostic disable-next-line: undefined-doc-name
---@field opt UndefinedCascadeField?
local cascadeHolder = {}
local cascadeOpt = cascadeHolder.opt
--    ^ hover: (local) cascadeOpt: any

---@diagnostic disable-next-line: undefined-doc-name
---@alias CascadeHandle UndefinedCascadeHandle?

---@param handle CascadeHandle
local function useCascadeHandle(handle) return handle end
useCascadeHandle(1)

-- An alias none of whose members resolves stays unresolved: each use reports it.
---@diagnostic disable-next-line: undefined-doc-name
---@alias CascadeNoMembers UndefinedCascadeA | UndefinedCascadeB

---@diagnostic disable-next-line: undefined-doc-name
---@param value CascadeNoMembers
local function useNoMembers(value) return value end
--             ^ hover: (local) function useNoMembers(value)

-- ── A class's hover lists its fields in the order the class defines them ────
-- Its own fields come first, by position: the `@field`s, constructor entries,
-- later writes, methods and the fields its methods write on `self`; a field it
-- redeclares keeps its own position. The inherited fields follow, in the
-- parent's order.
---@class FieldOrderBase
---@field zulu number
---@field alpha string
---@field mike boolean

---@class FieldOrderChild : FieldOrderBase
---@field name string
---@field count number
---@field mike boolean
---@diagnostic disable-next-line: missing-fields
local FieldOrderChild = {
    built = true,
}
FieldOrderChild.later = 1

function FieldOrderChild:Method()
    ---@diagnostic disable-next-line: inject-field
    self.fromSelf = "x"
end

---@type FieldOrderChild
local fieldOrder = nil
--    ^ hover: (local) fieldOrder: FieldOrderChild {\n  name: string,\n  count: number,\n  mike: boolean,\n  built: boolean,\n  later: number,\n  Method: fun(self: FieldOrderChild),\n  fromSelf: string,\n  zulu: number,\n  alpha: string\n}

---@type FieldOrderChild
--        ^ hover: (class) FieldOrderChild {\n  name: string,\n  count: number,\n  mike: boolean,\n  built: boolean,\n  later: number,\n  Method: fun(self: FieldOrderChild),\n  fromSelf: string,\n  zulu: number,\n  alpha: string\n}
local _fieldOrderAgain = nil

-- An enum's members, in the order its table lists them.
---@enum FieldOrderEnum
local FieldOrderEnum = {
--    ^ hover: (local) FieldOrderEnum: FieldOrderEnum {\n  Zero = 0,\n  Two = 2,\n  One = 1\n}
    Zero = 0,
    Two = 2,
    One = 1,
}

-- An intersection lists a subclass's own fields before the ones it inherits from
-- another member, whichever member comes first.
---@type FieldOrderBase & FieldOrderChild
local _fieldOrderBoth = nil
--    ^ hover: (local) _fieldOrderBoth: FieldOrderChild {\n  name: string,\n  count: number,\n  mike: boolean,\n  built: boolean,\n  later: number,\n  Method: fun(self: FieldOrderChild),\n  fromSelf: string,\n  zulu: number,\n  alpha: string\n}

-- A field two parents declare lists with the one a read finds, and its type.
---@class FieldOrderDiamond : FieldOrderLeft, FieldOrderRight
---@class FieldOrderLeft : FieldOrderRoot
---@class FieldOrderRight
---@field x string
---@class FieldOrderRoot
---@field x number
---@type FieldOrderDiamond
local fieldOrderDiamond = nil
--    ^ hover: (local) fieldOrderDiamond: FieldOrderDiamond {\n  x: string\n}
local _ = fieldOrderDiamond.x
--                          ^ hover: (field) x: string

-- A parent's `@field` its file then assigns stays with the parent's fields.
---@class FieldOrderRunner
---@field run fun(self: FieldOrderRunner)
---@field other number
local FieldOrderRunner = {}
function FieldOrderRunner:run() end

---@class FieldOrderRunnerChild : FieldOrderRunner
---@field own number

---@type FieldOrderRunnerChild
local fieldOrderRunner = nil
--    ^ hover: (local) fieldOrderRunner: FieldOrderRunnerChild {\n  own: number,\n  run: fun(self: FieldOrderRunner),\n  other: number\n}

-- Three levels: each class's own fields, nearest class first.
---@class FieldOrderGrand
---@field gZ number
---@field gA number
---@class FieldOrderMid : FieldOrderGrand
---@field mZ number
---@field mA number
---@class FieldOrderLeaf : FieldOrderMid
---@field lZ number
---@type FieldOrderLeaf
local fieldOrderLeaf = nil
--    ^ hover: (local) fieldOrderLeaf: FieldOrderLeaf {\n  lZ: number,\n  mZ: number,\n  mA: number,\n  gZ: number,\n  gA: number\n}

-- A parent's constructor entries list with the parent's fields.
---@class FieldOrderCtorParent
local FieldOrderCtorParent = { zz = 1, bb = 2 }
---@class FieldOrderCtorChild : FieldOrderCtorParent
---@field own number
---@type FieldOrderCtorChild
local fieldOrderCtor = nil
--    ^ hover: (local) fieldOrderCtor: FieldOrderCtorChild {\n  own: number,\n  zz: number,\n  bb: number\n}
