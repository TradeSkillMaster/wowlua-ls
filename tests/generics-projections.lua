---@diagnostic disable: unused-local
-- Test: `params<F>` and `returns<F>` utility-type projections.

---@class GenericRegistry<F>
local GenericRegistry = {}

---@param key string
---@return returns<F>
---@diagnostic disable-next-line: missing-return
function GenericRegistry:Peek(key) end

---@param key string
---@param ... params<F>
---@return returns<F>
---@diagnostic disable-next-line: missing-return
function GenericRegistry:Call(key, ...) end

---@class GPFrame
---@field id number
local GPFrame = {}

-- ── Baseline: returns<F> resolves to F's return type ────────────────────────

---@type GenericRegistry<fun(name: string): GPFrame>
local frameReg = {}

local peek = frameReg:Peek("k")
--    ^ hover: (local) peek: GPFrame {

-- ── Baseline: params<F> positional validation ───────────────────────────────

---@type GenericRegistry<fun(name: string, count: number)>
local argReg = {}

-- Correct args: no diag.
argReg:Call("k", "Shou", 3)

-- Wrong type at vararg position: type-mismatch.
argReg:Call("k", 42, 3)
--               ^ diag: type-mismatch

-- Missing args: missing-parameter.
argReg:Call("k")
--    ^ diag: missing-parameter

-- Too many args: redundant-parameter.
argReg:Call("k", "a", 1, "extra")
--                       ^ diag: redundant-parameter

-- ── Unbound F: hover at class declaration shows raw projection ──────────────

function GenericRegistry:CallDecl(key, ...) end
--                       ^ hover: (method) function GenericRegistry:CallDecl(key, ...)

-- ── Multi-return F: returns<F> carries every value F returns ─────────────────

---@type GenericRegistry<fun(k: string): string, boolean>
local multiReg = {}

-- Taking only the first value is ordinary Lua (no diagnostic).
local truncated = multiReg:Peek("k")
--    ^ hover: (local) truncated: string

local peekStr, peekBool = multiReg:Peek("k")
--             ^ hover: (local) peekBool: boolean

-- A function that only passes the call on keeps F's later values too.
local function peekVia() return multiReg:Peek("k") end
local viaStr, viaBool = peekVia()
--    ^ hover: (local) viaStr: string
--            ^ hover: (local) viaBool: boolean

-- ── Tuple-union F ────────────────────────────────────────────────────────────

---@type GenericRegistry<fun(k: string): (number, boolean) | (nil, string)>
local tupleReg = {}

local tupleOut = tupleReg:Peek("k")
--    ^ hover: (local) tupleOut: number?

local tupleNum, tupleSecond = tupleReg:Peek("k")
--              ^ hover: (local) tupleSecond: string | boolean

local function tupleVia() return tupleReg:Peek("k") end
local tupleViaNum, tupleViaSecond = tupleVia()
--                 ^ hover: (local) tupleViaSecond: string | boolean

-- ── Free generic function: `@return returns<F>` ──────────────────────────────

---@generic F
---@param fn F
---@return returns<F>
local function runFn(fn)
    return fn()
end

---@return boolean, string
local function tryLoad()
    return false, "not ready"
end

local loadOk = runFn(tryLoad)
--    ^ hover: (local) loadOk: boolean

local loadOk2, loadErr2 = runFn(tryLoad)
--             ^ hover: (local) loadErr2: string

-- Passed on through `return`, as `return tryLoad()` would be.
local function load() return runFn(tryLoad) end
local loadA, loadB = load()
--    ^ hover: (local) loadA: boolean
--           ^ hover: (local) loadB: string

-- Two wrappers deep: the inner closure's returns expand first.
local function loadNested() return runFn(function() return runFn(tryLoad) end) end
local nestedA, nestedB = loadNested()
--             ^ hover: (local) nestedB: string

-- Beside a return statement of its own arity.
---@param early boolean
local function loadMixed(early)
    if early then return true, "cached" end
    return runFn(tryLoad)
end
local mixedA, mixedB = loadMixed(false)
--            ^ hover: (local) mixedB: string

-- F with a variadic tail: the wrapper keeps F's declared values, as
-- `return tail()` would.
---@return string, ...number
local function withTail() return "a", 1, 2 end
local function tailVia() return runFn(withTail) end
local tailA, tailB = tailVia()
--           ^ hover: (local) tailB: number

-- F left unbound (an unannotated parameter): nothing to expand.
local function forward(f) return runFn(f) end

-- ── A projection before another `@return` keeps F's first value only ───────
-- `return fn(), "s"` truncates `fn()` to one value; the next slot is the
-- declared `string`, not F's second value.
---@generic F
---@param fn F
---@return returns<F>
---@return string
local function runThenTag(fn) return fn(), "tag" end

---@return number, boolean
local function numBool() return 1, true end

local taggedNum, taggedTag = runThenTag(numBool)
--    ^ hover: (local) taggedNum: number
--               ^ hover: (local) taggedTag: string

-- ── Malformed: params<F> in non-vararg position ─────────────────────────────

---@class BadPosClass<F>
local BadPosClass = {}

---@generic F
---@param self BadPosClass<F>
---@param bogus params<F>
function BadPosClass:Bogus(bogus) end
--                          ^ diag: malformed-annotation

-- ── Malformed: params<F> in @return ─────────────────────────────────────────

---@class BadRetClass<F>
local BadRetClass = {}

---@generic F
---@param self BadRetClass<F>
---@return params<F>
function BadRetClass:BogusRet() end
--                    ^ diag: malformed-annotation

-- ── Malformed: projection shape errors ──────────────────────────────────────

---@generic F
---@param self BadPosClass<F>
---@return returns<returns<F>>
function BadPosClass:Circular() end
--                    ^ diag: malformed-annotation

---@generic F
---@param self BadPosClass<F>
---@return returns<NotAGeneric>
function BadPosClass:BadGeneric() end
--                    ^ diag: malformed-annotation

-- ── Unbound F at a call site: projections degrade gracefully ────────────────

-- When F is not bound (no @type on the receiver), projections don't fire.
-- Caller gets no extra diagnostics; return type falls back to `any`.
---@param anyReg GenericRegistry
local function usingUnbound(anyReg)
    anyReg:Call("k", 1, "s", 5)
end

-- ── Inline fun() with params<F> projection ──────────────────────────────────

-- A wrapper that changes the return type but preserves param types.
---@generic F
---@param func F
---@return fun(...: params<F>): string
local function wrapString(func)
    return function(...)
        func(...)
        return ""
    end
end

local wrapped = wrapString(function(arg1, arg2)
    return 0
end)

wrapped("hello", 42)
-- ^ hover: (local) function wrapped(arg1, arg2)

-- ── Inline fun() with returns<F> projection ─────────────────────────────────

---@generic F
---@param func F
---@return fun(key: string): returns<F>
local function wrapKeyed(func)
    return function(key)
        return func(key)
    end
end

local keyed = wrapKeyed(function(x)
    return 123
end)

local keyedResult = keyed("k")
--    ^ hover: (local) keyedResult: number

-- ── Inline fun() with both params<F> and returns<F> ─────────────────────────

---@generic F
---@param func F
---@return fun(...: params<F>): returns<F>
local function wrapIdentity(func)
    return function(...)
        return func(...)
    end
end

local identity = wrapIdentity(function(a, b)
    return true
end)

local idResult = identity("x", 5)
--    ^ hover: (local) idResult: true

-- ── Mixed named params + params<F> projection ───────────────────────────────

---@generic F
---@param func F
---@return fun(ctx: string, ...: params<F>): string
local function wrapWithCtx(func)
    return function(ctx, ...)
        func(...)
        return ctx
    end
end

---@param x number
---@param y number
---@return number
local function add(x, y) return x + y end

local ctxWrapped = wrapWithCtx(add)
--    ^ hover: (local) function ctxWrapped(ctx: string, x: number, y: number)

-- ── returns<F, index>: offset-aware return projection ─────────────────────

-- A select-like function that projects returns starting at a given offset.
---@generic F
---@param index integer
---@param ... returns<F>
---@return returns<F, index>
local function mySelect(index, ...) end

---@return string
---@return number
---@return boolean
---@return string
---@diagnostic disable-next-line: missing-return
local function multiRet() end

-- select(1, ...) → first return: string
local s1 = mySelect(1, multiRet())
--    ^ hover: (local) s1: string

-- select(2, ...) → second return: number
local s2 = mySelect(2, multiRet())
--    ^ hover: (local) s2: number

-- select(3, ...) → third return: boolean
local s3 = mySelect(3, multiRet())
--    ^ hover: (local) s3: boolean

-- select(4, ...) → fourth return: string
local s4 = mySelect(4, multiRet())
--    ^ hover: (local) s4: string


_G.useProjections = { frameReg, argReg, multiReg, tupleReg, BadPosClass, BadRetClass, peek, truncated, tupleOut, usingUnbound,
    peekStr, peekVia, viaStr, viaBool, tupleNum, tupleSecond, tupleViaNum, tupleViaSecond, loadOk, loadOk2, loadErr2, loadA, loadB,
    nestedA, nestedB, mixedA, mixedB, tailA, tailB, forward, taggedNum, taggedTag, wrapString, wrapped, wrapKeyed, keyed, keyedResult, wrapIdentity, identity, idResult, wrapWithCtx, ctxWrapped, add, mySelect, multiRet, s1, s2, s3, s4 }

-- ── A projection beside other union members keeps them ───────────────────────
-- `(true, returns<F>) | (false, string)`: the second slot is F's return or
-- `string`, in this file as for `pcall` in the stubs.
---@generic F
---@param f F
---@param ... params<F>
---@return (true, returns<F>) | (false, string)
---@diagnostic disable-next-line: missing-return
local function protect(f, ...) end

---@return number
local function protected() return 1 end

local protectOk, protectVal = protect(protected)
--               ^ hover: (local) protectVal: number | string

-- Passed on through `return`, each case keeps the values F gives it: the
-- success case ends in every value of F, and the cases still narrow together.
---@return boolean, string
local function protectedPair() return true, "x" end
local function protectVia() return protect(protectedPair) end
local viaOk, viaFirst, viaSecond = protectVia()
--           ^ hover: (local) viaFirst: string | boolean
--                     ^ hover: (local) viaSecond: string?
if viaOk then
    local viaNarrowed = viaSecond
    --    ^ hover: (local) viaNarrowed: string
end

_G.useProtect = { protectOk, protectVal, protectVia, viaOk, viaFirst, viaSecond }
