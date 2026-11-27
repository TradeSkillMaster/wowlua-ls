---@diagnostic disable: undefined-global, unused-local

-- No stubs here: this stands in for the stub's `error`, which is `@noreturn`.
---@noreturn
local function error(...) end

local function _consume(...) end

-- ── All-or-nothing: tuple-union returns ──────────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function allOrNothing()
    if math.random() > 0.5 then
        return "Alice", 42
    end
end
_consume(allOrNothing)

-- Baseline: without narrowing, types are optional
local a1, b1 = allOrNothing()
local _ = a1
--        ^ hover: (local) a1: string?  def: local
local _ = b1
--        ^ hover: (local) b1: number?  def: local

-- ── Bare truthiness narrows siblings ────────────────────────────────────

local a2, b2 = allOrNothing()
if a2 then
    local _ = a2
    --        ^ hover: (local) a2: string  def: local
    local _ = b2
    --        ^ hover: (local) b2: number  def: local
end

-- ── Sibling narrowing does NOT leak past a non-exiting branch ───────────
-- Regression: `if a then ... end` (no early exit) narrows the sibling `b`
-- inside the then-branch via an OverloadNarrow version pushed in the inner
-- scope. References AFTER the if-block must see the un-narrowed (optional)
-- type — the narrowing was conditional on `a` being truthy at that point,
-- which is no longer guaranteed once the branch ends.
local a2x, b2x = allOrNothing()
if a2x then
    local _ = b2x
    --        ^ hover: (local) b2x: number  def: local
end
local _ = a2x
--        ^ hover: (local) a2x: string?  def: local
local _ = b2x
--        ^ hover: (local) b2x: number?  def: local

-- ── Nil comparison narrows siblings ─────────────────────────────────────

local a3, b3 = allOrNothing()
if a3 ~= nil then
    local _ = a3
    --        ^ hover: (local) a3: string
    local _ = b3
    --        ^ hover: (local) b3: number
end

-- ── Inverse nil comparison (else branch) narrows siblings ───────────────

local a4, b4 = allOrNothing()
if a4 == nil then
    _consume("nil path")
else
    local _ = a4
    --        ^ hover: (local) a4: string
    local _ = b4
    --        ^ hover: (local) b4: number
end

-- ── Early exit with `if not x then error() end` ────────────────────────

local a5, b5 = allOrNothing()
if not a5 then
    error("expected value")
end
local _ = a5
--        ^ hover: (local) a5: string  def: local
local _ = b5
--        ^ hover: (local) b5: number  def: local

-- ── Declaration-site hover: guard symbol matches its sibling ────────────
-- Regression: an early-exit guard narrows its own symbol scope-wide, but the
-- declaration/assignment line textually precedes the guard, so hovering there
-- must show the un-narrowed (optional) type. This must match the sibling, which
-- is narrowed via position-aware versions and already shows the optional type
-- at the declaration. After the guard, both narrow.
local ag, bg = allOrNothing()
--    ^ hover: (local) ag: string?
--        ^ hover: (local) bg: number?
if not ag then
    return
end
local _ = ag
--        ^ hover: (local) ag: string
local _ = bg
--        ^ hover: (local) bg: number

-- ── Early exit with `if x == nil then return end` ───────────────────────

local a6, b6 = allOrNothing()
if a6 == nil then
    return
end
local _ = a6
--        ^ hover: (local) a6: string
local _ = b6
--        ^ hover: (local) b6: number

-- ── Assert narrows siblings ─────────────────────────────────────────────

local a7, b7 = allOrNothing()
assert(a7)
local _ = a7
--        ^ hover: (local) a7: string
local _ = b7
--        ^ hover: (local) b7: number

-- ── Nested scope inherits sibling narrowing ─────────────────────────────

local a8, b8 = allOrNothing()
if a8 then
    if true then
        local _ = b8
        --        ^ hover: (local) b8: number
    end
end

-- ── BranchMerge: branch reassignment survives nested sibling narrowing ──
-- Regression: BranchMerge computes a branch's merge contribution via
-- `version_for_scope(sym, branch_scope)`, picking the "latest visible"
-- version of an assigned symbol in that branch (so post-assignment
-- narrowing in the branch's own scope can refine the merge type).
-- A nested sub-branch's OverloadNarrow used to leak into that lookup,
-- which would have made the merge contribution depend on the nested
-- guard. The fix ensures BranchMerge sees the in-branch reassignment
-- itself even when a nested sub-branch narrows the same sibling.
local function bmTest(cond)
    local bm_a, bm_b = allOrNothing()
    if cond then
        bm_a, bm_b = allOrNothing()  -- real reassignment in this branch
        if bm_a then
            -- nested sibling-narrowing on bm_b here pushes an OverloadNarrow
            -- in a descendant scope. BranchMerge for the outer if must not
            -- mistake that for bm_b's branch contribution.
            local _ = bm_b
            --        ^ hover: (local) bm_b: number  def: local
        end
    end
    -- After the outer if (with implicit else), bm_b's merge =
    -- branch contribution (number?) ∪ implicit-else (pre-if, number?).
    -- A leak would have narrowed the branch contribution to `number` and
    -- the implicit-else strip would still produce `number?` overall — so
    -- this assertion alone wouldn't catch the leak. The catch is below:
    -- bm_a in the implicit-else path must still be the pre-if optional.
    local _ = bm_a
    --        ^ hover: (local) bm_a: string?  def: local
    local _ = bm_b
    --        ^ hover: (local) bm_b: number?  def: local
    return bm_a, bm_b
end
_consume(bmTest)

-- ── find_function_for_symbol: nested narrowing chain still discovers callee ──
-- Regression: `narrow_siblings` traces back from a sibling's type_source via
-- `find_function_for_symbol` to locate the return-only overloads. When the
-- narrowing fires from a deeply nested scope, the sibling-lookup must still
-- reach the original FunctionCall through any intervening narrowing-only
-- versions. If it can't, the inner narrowing silently no-ops and `ar` stays
-- optional below.
local ar, br = allOrNothing()
if ar then
    if br then
        local _ = br
        --        ^ hover: (local) br: number  def: local
        if true then
            -- Deepest scope: narrowing `br ~= nil` here triggers a fresh
            -- sibling lookup. find_function_for_symbol(ar, deepest) must
            -- still resolve `ar`'s function via the destructure version in
            -- the outermost scope.
            if br ~= nil then
                local _ = ar
                --        ^ hover: (local) ar: string  def: local
            end
        end
    end
end

-- ── Three return values ─────────────────────────────────────────────────

---@return (string name, number level, boolean active)
---      | (nil, nil, nil)
local function threeReturns()
    if math.random() > 0.5 then
        return "Bob", 10, true
    end
end
_consume(threeReturns)

local t1, t2, t3 = threeReturns()
if t1 then
    local _ = t2
    --        ^ hover: (local) t2: number
    local _ = t3
    --        ^ hover: (local) t3: boolean
end

-- ── No tuple-union: siblings NOT narrowed ──────────────────────

---@return string? name
---@return number? level
local function noOverload()
    if math.random() > 0.5 then
        return "Carol", 99
    end
end
_consume(noOverload)

local n1, n2 = noOverload()
if n1 then
    local _ = n2
    --        ^ hover: (local) n2: number?
end

-- ── Values of different calls are not siblings ──────────────────────────
-- Regression: a call before the last expression gives one value, so in
-- `local x, y = F(), G()` narrowing `x` must not narrow `y` as if it were
-- F's second value (it took F's first-value type).

---@return boolean
local function flagValue() return true end
_consume(flagValue)

local dn1, dflag1 = allOrNothing(), flagValue()
if dn1 then
    local _ = dflag1
    --        ^ hover: (local) dflag1: boolean
end

local function _assignDifferentCalls()
    local dn2, dflag2
    dn2, dflag2 = allOrNothing(), flagValue()
    if not dn2 then return end
    local _ = dflag2
    --        ^ hover: (local) dflag2: boolean
end
_consume(_assignDifferentCalls)

-- Nor does a guard on the later call's value narrow the earlier one's.
local dn4, dflag4 = allOrNothing(), flagValue()
if dflag4 then
    local _ = dn4
    --        ^ hover: (local) dn4: string?
end

-- The values the last call fills are still siblings.
local dflag3, dn3, dlv3 = flagValue(), allOrNothing()
if dn3 then
    local _ = dlv3
    --        ^ hover: (local) dlv3: number
    local _ = dflag3
    --        ^ hover: (local) dflag3: boolean
end

-- A sibling written another call's value since the group's call leaves the
-- group: a guard on it says nothing about the others, nor theirs about it,
-- even at the same return position.

---@return (boolean ok, table data) | (nil, nil)
local function okOrNothing()
    if math.random() > 0.5 then return true, {} end
end
_consume(okOrNothing)

local function _reassignedGuard()
    local rn, rlv = allOrNothing()
    rn = okOrNothing()
    if rn then
        local _ = rlv
        --        ^ hover: (local) rlv: number?
    end
end
_consume(_reassignedGuard)

local function _reassignedSibling()
    local rn, rlv = allOrNothing()
    rn = okOrNothing()
    if rlv then
        local _ = rn
        --        ^ hover: (local) rn: boolean?
    end
end
_consume(_reassignedSibling)

---@return boolean, boolean
local function twoFlags() return true, false end
_consume(twoFlags)

local function _regroupedSibling()
    local rn, rlv = allOrNothing()
    local rflag
    rn, rflag, rlv = allOrNothing(), twoFlags()
    if rn then
        local _ = rlv
        --        ^ hover: (local) rlv: boolean
    end
end
_consume(_regroupedSibling)

local function _literalGuard()
    local rn, rlv = allOrNothing()
    rn = "fixed"
    if rn then
        local _ = rlv
        --        ^ hover: (local) rlv: number?
    end
end
_consume(_literalGuard)

-- ── Check second return narrows first sibling ───────────────────────────

local c1, c2 = allOrNothing()
if c2 then
    local _ = c1
    --        ^ hover: (local) c1: string
end

-- ── Table.Method() tuple-union narrows siblings ─────────────────

local Scanner = {}

---@return (number speciesId, number level, number quality)
---      | (nil, nil, nil)
function Scanner.GetInfo()
    if math.random() > 0.5 then
        return 1, 2, 3
    end
    return nil, nil, nil
end
_consume(Scanner)

local s1, s2, s3 = Scanner.GetInfo()
if s1 then
    local _ = s1
    --        ^ hover: (local) s1: number
    local _ = s2
    --        ^ hover: (local) s2: number
    local _ = s3
    --        ^ hover: (local) s3: number
end

-- ── Compound guard (x and x > 0) still narrows siblings ─────────────────

local g1, g2, g3 = Scanner.GetInfo()
if g1 and g1 > 0 then
    local _ = g2
    --        ^ hover: (local) g2: number
    local _ = g3
    --        ^ hover: (local) g3: number
end

-- ── And-chain: a string `~=` guard on a surviving sibling still narrows ──
-- The `name ~= "skip"` term pushes a CastRemove version on `name`. Sibling
-- narrowing (driven by the truthy `active` term, which eliminates the nil
-- case) must see through that CastRemove rather than treat `name` as
-- reassigned and skip it.

---@return (string name, number level, boolean active)
---      | (nil, nil, nil)
local function castNarrow()
    if math.random() > 0.5 then
        return "Dot", 5, true
    end
end
_consume(castNarrow)

local cn1, cn2, cn3 = castNarrow()
if cn3 and cn1 ~= "skip" then
    local _ = cn1
    --        ^ hover: (local) cn1: string
    local _ = cn2
    --        ^ hover: (local) cn2: number
end

-- ── Numeric discriminator: `if a > 0` eliminates the `0` literal case ──
-- The success case has a number-literal-free slot 0; the failure case is
-- discriminated purely by the literal `0`. A `> 0` guard drops the `0` case
-- (0 > 0 is false), so the sibling narrows to its success-case type.

---@return (number count, string label) | (0, nil)
local function numDisc()
    if math.random() > 0.5 then
        return 5, "ok"
    end
    return 0, nil
end
_consume(numDisc)

local nd1, nd2 = numDisc()
if nd1 > 0 then
    local _ = nd2
    --        ^ hover: (local) nd2: string
end

-- ── Nil-slot elimination: `if a > 0` eliminates a pure-nil slot-0 case ──
-- Unlike the `0` literal above, this tests the `Nil => false` path in
-- `overload_type_survives_num_compare` — an ordered comparison errors on nil,
-- so nil cases cannot survive the then-branch.

---@return (number count, string label) | (nil, nil)
local function numOrNil()
    if math.random() > 0.5 then
        return 5, "ok"
    end
    return nil, nil
end
_consume(numOrNil)

local nn1, nn2 = numOrNil()
if nn1 > 0 then
    local _ = nn2
    --        ^ hover: (local) nn2: string
end

-- ── Compound numeric + truthy: mirrors the real addon usage ──
-- `(number, string, number) | (0, nil, nil)` with `if a > 1 and c then`.
-- The `> 1` term drops the `0` case for the slot-0 discriminator and the
-- truthy `c` term independently eliminates the nil case for slot 2.

---@return (number total, string top, number elapsed) | (0, nil, nil)
local function numTriple()
    if math.random() > 0.5 then
        return 9, "addon", 3
    end
    return 0, nil, nil
end
_consume(numTriple)

local nt1, nt2, nt3 = numTriple()
if nt1 > 1 and nt3 then
    local _ = nt2
    --        ^ hover: (local) nt2: string
    local _ = nt3
    --        ^ hover: (local) nt3: number
end

-- ══════════════════════════════════════════════════════════════════════════
-- Callee-side enforcement: grouped-return-mismatch diagnostic
-- ══════════════════════════════════════════════════════════════════════════

-- ── Valid: returns all values ────────────────────────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function validAll()
    return "Alice", 42
end
_consume(validAll)

-- ── Valid: bare return (nothing) ────────────────────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function validNone()
    ---@diagnostic disable-next-line: redundant-return
    return
end
_consume(validNone)

-- ── Invalid: partial return (some nil, some not) ────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function invalidPartial()
    return "Alice", nil
    --     ^ diag: grouped-return-mismatch ~returned (string, nil) but expected (string, number) | (nil, nil)
end
_consume(invalidPartial)

-- ── Invalid: reversed partial ───────────────────────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function invalidReversed()
    return nil, 42
    --     ^ diag: grouped-return-mismatch ~returned (nil, number) but expected (string, number) | (nil, nil)
end
_consume(invalidReversed)

-- ── Valid: return nil, nil (matches nil case) ───────────────────────────

---@return (string name, number level)
---      | (nil, nil)
local function validAllNil()
    return nil, nil
end
_consume(validAllNil)

-- ══════════════════════════════════════════════════════════════════════════
-- Annotation validation diagnostics
-- ══════════════════════════════════════════════════════════════════════════

-- ── Invalid: @overload with garbage content ───────────────────────────────

---@overload gibberish
-- ^ diag: malformed-annotation
local function badOverload() end
_consume(badOverload)

-- ── Invalid: mixing tuple-union and legacy @return on the same function ──

---@return boolean isValid
---@return (string name, number level)
---      | (nil, nil)
local function mixedStyle()
--            ^ diag: malformed-annotation
    return true
end
_consume(mixedStyle)

-- ── Arity mismatch: shorter cases are implicitly nil-padded ──────────────

---@return (string name, number level)
---      | (nil)
local function maybeMissing()
    if math.random() > 0.5 then
        return "hi", 1
    else
        return nil
    end
end
_consume(maybeMissing)

-- Column 2 picks up nil from the shorter case
local mm_name, mm_level = maybeMissing()
local _ = mm_name
--        ^ hover: (local) mm_name: string?
local _ = mm_level
--        ^ hover: (local) mm_level: number?

-- Narrowing: `if name then` → case 1 only, so level is number
if mm_name then
    local _ = mm_level
    --        ^ hover: (local) mm_level: number
end

-- ── Valid: delegating to callee with tuple-union returns ───────────────

---@return number uuid
---@return ...any
---@diagnostic disable-next-line: missing-return
local function innerFunc(n, ...)
    if n then
        return n, ...
    end
end
_consume(innerFunc)

---@return number uuid
---@return ...any
local function delegatingFunc(...)
    return innerFunc(1, ...)
end
_consume(delegatingFunc)

-- ── Variadic return expansion (...T) ─────────────────────────────────

---@return number uuid
---@return ...any
local function getStuff()
    return 1, "a", true, nil
end
_consume(getStuff)

-- Hover shows the declaration-style format with vararg return
local _ = getStuff
--        ^ hover: (local) function getStuff()

-- All return slots beyond the first are filled by the vararg type
local gs_uuid, gs_a, gs_b, gs_c = getStuff()
local _ = gs_uuid
--        ^ hover: (local) gs_uuid: number
local _ = gs_a
--        ^ hover: (local) gs_a: any
local _ = gs_b
--        ^ hover: (local) gs_b: any
local _ = gs_c
--        ^ hover: (local) gs_c: any

-- Variadic return with typed inner type
---@return string name
---@return ...number
local function getScores()
    return "Alice", 10, 20, 30
end
_consume(getScores)

local _ = getScores
--        ^ hover: (local) function getScores()

local sc_name, sc_a, sc_b = getScores()
local _ = sc_name
--        ^ hover: (local) sc_name: string
local _ = sc_a
--        ^ hover: (local) sc_a: number
local _ = sc_b
--        ^ hover: (local) sc_b: number

-- Returning more values than declared is okay with vararg return
---@return string
---@return ...number
local function varRetExtra()
    return "hi", 1, 2, 3
end
_consume(varRetExtra)

-- Returning fewer values is okay (vararg part is optional)
---@return string
---@return ...number
local function varRetMin()
    return "hi"
end
_consume(varRetMin)

-- LuaLS-style vararg return: `@return type ...` (trailing ellipsis)
---@return string
---@return number ...
local function getScoresTrailing()
    return "Alice", 10, 20, 30
end
local tName, tSc = getScoresTrailing()
--    ^ hover: (local) tName: string
--            ^ hover: (local) tSc: number

-- fun() return types still work with commas (inside parens)
---@param f fun(): string, number
local function takeFunRet(f)
    local s, n = f()
    local _ = s
    --        ^ hover: (local) s: string
    local _ = n
    --        ^ hover: (local) n: number
end
_consume(takeFunRet)

-- @return with fun() type still works
---@return fun(): string, number
local function returnFun()
    return function() return "a", 1 end
end
_consume(returnFun)

-- ══════════════════════════════════════════════════════════════════════════
-- Non-optional primary returns made optional by a nil case
-- ══════════════════════════════════════════════════════════════════════════

---@return (number uuid, string name)
---      | (nil, nil)
local function nonOptReturns()
    if math.random() > 0.5 then
        return 1, "Alice"
    end
end
_consume(nonOptReturns)

-- Baseline: the nil case makes positions optional even without `?`
local no1, no2 = nonOptReturns()
local _ = no1
--        ^ hover: (local) no1: number?
local _ = no2
--        ^ hover: (local) no2: string?

-- Assert narrows both via sibling narrowing
local no3, no4 = nonOptReturns()
assert(no3)
local _ = no3
--        ^ hover: (local) no3: number
local _ = no4
--        ^ hover: (local) no4: string

-- ══════════════════════════════════════════════════════════════════════════
-- Multi-return tuple-union narrowing: propagation to ALL siblings
-- ══════════════════════════════════════════════════════════════════════════

-- ── 3-return tuple-union with varied types per case ───────────────────────

---@return (true ok, number detail, nil extra)
---      | (false, nil, nil)
---      | (false, string, string)
local function validateResult()
    if math.random() > 0.66 then
        return true, 42, nil
    elseif math.random() > 0.33 then
        return false, nil, nil
    else
        return false, "error", "bad input"
    end
end
_consume(validateResult)

-- Truthiness guard on ok → only case 1 (true, number) compatible
local vr1, vr2, vr3 = validateResult()
if vr1 then
    local _ = vr2
    --        ^ hover: (local) vr2: number
    local _ = vr3
    --        ^ hover: (local) vr3: nil
end

-- Early exit with not → only case 1 compatible after
local vr4, vr5, vr6 = validateResult()
if not vr4 then return end
local _ = vr5
--        ^ hover: (local) vr5: number
local _ = vr6
--        ^ hover: (local) vr6: nil

-- Truthiness guard on detail (position 1) → cases 1 and 3 compatible
local vr7, vr8, vr9 = validateResult()
if vr8 then
    -- case 1: (true, number, nil) — number is truthy ✓
    -- case 2: (false, nil, nil) — nil is falsy ✗
    -- case 3: (false, string, string) — string is truthy ✓
    -- So vr7 is true|false = boolean, vr9 is nil|string
    local _ = vr7
    --        ^ hover: (local) vr7: boolean
    local _ = vr9
    --        ^ hover: (local) vr9: string?
end

-- Nil comparison on detail → cases 1 and 3 compatible
local vr10, vr11, vr12 = validateResult()
if vr11 ~= nil then
    local _ = vr10
    --         ^ hover: (local) vr10: boolean
    local _ = vr12
    --         ^ hover: (local) vr12: string?
end

-- ── Cascading narrowing: guard ok, then guard detail ──────────────────────

---@class TestEnum
local TestEnum = {}

---@return (true ok, number detail, nil extra)
---      | (false, nil, nil)
---      | (false, TestEnum, string)
local function cascadeResult()
    if math.random() > 0.66 then
        return true, 42, nil
    elseif math.random() > 0.33 then
        return false, nil, nil
    else
        return false, TestEnum, "bad input"
    end
end
_consume(cascadeResult)

-- Guard ok (truthy) → only case 1 (true, number, nil)
local cr1, cr2, cr3 = cascadeResult()
if cr1 then
    local _ = cr2
    --        ^ hover: (local) cr2: number
    local _ = cr3
    --        ^ hover: (local) cr3: nil
end

-- Guard detail (truthy) → cases 1 and 3
-- Then extra = nil | string
local cr4, cr5, cr6 = cascadeResult()
if cr5 then
    local _ = cr6
    --        ^ hover: (local) cr6: string?
end

-- Assert on detail → cases 1 and 3, extra = nil | string
local cr7, cr8, cr9 = cascadeResult()
assert(cr8)
local _ = cr9
--        ^ hover: (local) cr9: string?

-- ══════════════════════════════════════════════════════════════════════════
-- Falsy-direction narrowing: `if x then return end` + outer references
-- ══════════════════════════════════════════════════════════════════════════

---@return (true isValid, number v2, nil v3)
---      | (false, nil, string)
local function flowValidate()
    return true, 0, nil
end
_consume(flowValidate)

-- Early exit on truthy: falsy branch narrows siblings via StripTruthy
local fv1, fv2, fv3 = flowValidate()
if fv1 then return end
local _ = fv2
--        ^ hover: (local) fv2: nil
local _ = fv3
--        ^ hover: (local) fv3: string

-- Explicit else of `if x then ... else ... end`
local fv4, fv5, fv6 = flowValidate()
if fv4 then
    _consume(fv5)
else
    local _ = fv5
    --        ^ hover: (local) fv5: nil
    local _ = fv6
    --        ^ hover: (local) fv6: string
end

-- ══════════════════════════════════════════════════════════════════════════
-- Class-equality narrowing: `if x == CLASS_VALUE then ...`
-- ══════════════════════════════════════════════════════════════════════════

---@class ErrCode
local _ErrCode = {}

local ERR = {
    BAD = nil, ---@type ErrCode
    WORSE = nil, ---@type ErrCode
}

---@return (true ok, number? detail, nil extra)
---      | (false, nil, nil)
---      | (false, ErrCode, string)
local function cls() return true, 0, nil end
_consume(cls)

local ce1, ce2, ce3 = cls()
if ce2 == ERR.BAD then
    local _ = ce2
    --        ^ hover: (local) ce2: ErrCode
    local _ = ce3
    --        ^ hover: (local) ce3: string
end

-- Class-equality in an elseif keeps narrowing
local ce4, ce5, ce6 = cls()
if ce5 == ERR.BAD then
    _consume(ce5)
elseif ce5 == ERR.WORSE then
    local _ = ce5
    --        ^ hover: (local) ce5: ErrCode
    local _ = ce6
    --        ^ hover: (local) ce6: string
end

-- Negative: RHS not a pure identifier chain → no class-eq narrowing fires.
---@return ErrCode
local function getCode() return ERR.BAD end
_consume(getCode)

local ce7, ce8, ce9 = cls()
if ce8 == getCode() then
    local _ = ce8
    --        ^ hover: (local) ce8: number | nil | ErrCode
    local _ = ce9
    --        ^ hover: (local) ce9: string?
end

-- RHS resolves to a non-class but statically non-nil type → class-eq narrowing
-- is a no-op, but nil is stripped from ce11 (`ce11 == someStr` with a non-nil
-- string RHS proves ce11 is non-nil in the branch). ce12 (a sibling, not the
-- compared symbol) is unaffected.
local someStr = "hello"
local ce10, ce11, ce12 = cls()
if ce11 == someStr then
    local _ = ce11
    --        ^ hover: (local) ce11: number | ErrCode
    local _ = ce12
    --        ^ hover: (local) ce12: string?
end

-- Regression: narrowing from a sibling branch scope must not chain into an
-- outer-scope narrowing.
---@return (true ok, number detail)
---      | (false, nil)
local function pair() return true, 0 end
_consume(pair)

local p1, p2 = pair()
if p1 then return end
local _ = p2
--        ^ hover: (local) p2: nil

-- ══════════════════════════════════════════════════════════════════════════
-- Short-circuit `and`/`or` sibling narrowing
-- ══════════════════════════════════════════════════════════════════════════

---@return (string name, number count)
---      | (nil, nil)
local function scPair() end
_consume(scPair)

-- ── Bare-name `and`: count narrowed to number inside RHS ─────────────────
local sca1, scb1 = scPair()
local scs1 = sca1 and (sca1 .. tostring(scb1)) or ""
--                                       ^ hover: (local) scb1: number
_consume(scs1)

-- ── Nil comparison `and`: count narrowed to number inside RHS ────────────
local sca2, scb2 = scPair()
local scs2 = sca2 ~= nil and (sca2 .. tostring(scb2)) or ""
--                                              ^ hover: (local) scb2: number
_consume(scs2)

-- ── After the `and`, siblings revert to declared types ──────────────────
local sca3, scb3 = scPair()
local scu3 = sca3 and scb3
_consume(scu3)
local _ = scb3
--        ^ hover: (local) scb3: number?

-- ── Chained `and`: multi-guard narrowing narrows final sibling ──────────
---@return (string a, number b, boolean c)
---      | (nil, nil, nil)
local function scTriple() end
_consume(scTriple)

local sca4, scb4, scc4 = scTriple()
local scs4 = sca4 and scb4 and tostring(scc4) or ""
--                                       ^ hover: (local) scc4: boolean
_consume(scs4)

-- ── `or` LHS-inverse-nil (`x == nil or ...`): siblings narrowed in RHS ──
local sca5, scb5 = scPair()
local scs5 = sca5 == nil or tostring(scb5)
--                                   ^ hover: (local) scb5: number
_consume(scs5)

-- ── Chained `~= nil` guards narrow the final sibling in RHS ─────────────
local sca6, scb6, scc6 = scTriple()
local scs6 = sca6 ~= nil and scb6 ~= nil and tostring(scc6) or ""
--                                                    ^ hover: (local) scc6: boolean
_consume(scs6)

-- ── Negative: function WITHOUT tuple-union — siblings stay optional
---@return string? name
---@return number? count
local function scPairPlain() end
_consume(scPairPlain)

local scanp, scbnp = scPairPlain()
local scsnp = scanp and tostring(scbnp) or ""
--                                ^ hover: (local) scbnp: number?
_consume(scsnp)

-- ── Declaration-site hover doesn't leak sibling narrowing ──────────────
-- Regression: a class-eq / early-exit guard that narrows one tuple-union
-- sibling used to push `OverloadNarrow` versions that leaked into the
-- declaration-site hover of the other siblings via the "latest resolved
-- version" fallback.

---@class DeclHoverEnum
local DeclHoverEnum = {}
---@type DeclHoverEnum
local DECL_HOVER_MEMBER = nil

---@return (true ok, number? value, nil)
---      | (false ok, nil, nil)
---      | (false ok, DeclHoverEnum err, string arg)
---@diagnostic disable-next-line: missing-return
local function declHoverCheck() end
_consume(declHoverCheck)

local dha, dhb, dhc = declHoverCheck()
--    ^ hover: (local) dha: boolean
--         ^ hover: (local) dhb: number | nil | DeclHoverEnum
--              ^ hover: (local) dhc: string?
if dhb == DECL_HOVER_MEMBER then
    _consume(dha)
end
if dha then
    return
end
_consume(dhc)

-- ── Sibling narrowing after earlier reassignment (regression) ────────
-- When a variable is reassigned via a single-return function call (e.g. max())
-- before a multi-return reassignment, the version search must find the
-- multi-return FunctionCall (the latest), not the earlier single-return one.

---@return (number, number, number) | (nil, nil, nil)
local function tryCompute(x) return 1, 2, 3 end
_consume(tryCompute)

local function testReassignThenMultiReturn(x)
    local a = 0
    local b = 0
    local c = 10
    a = math.max(x, 0)
    b = math.max(x, 1)
    a, b, c = tryCompute(x)
    if not a then
        return nil
    end
    local _ = a
    --        ^ hover: (local) a: number  def: local
    local _ = b
    --        ^ hover: (local) b: number  def: local
    local _ = c
    --        ^ hover: (local) c: number  def: local
end
_consume(testReassignThenMultiReturn)

-- ── Forward-reference table field: sibling narrowing with synthesized overloads ──
-- When a function calls a table-field function defined LATER in the file,
-- the sibling narrowing must be deferred (field not yet set at build time)
-- and applied once the callee's synthesized return overloads are available.

local helpers = {}

---@class ForwardObj
local ForwardObj = {}

---@return (false, string, string?)|(true, nil, nil)
function ForwardObj:Validate()
    return true, nil, nil
end

local function wrapForwardCall()
    local obj, errType, errTokenStr = helpers.getObj("x")
    if obj then
        return true, nil, nil
    else
        local _ = errType
        --        ^ hover: (local) errType: string
        local _ = errTokenStr
        --        ^ hover: (local) errTokenStr: string?
        return false, errType, errTokenStr
    end
end
_consume(wrapForwardCall)

-- helpers.getObj is defined AFTER wrapForwardCall (forward reference)
---@return ForwardObj
local function makeObj() return ForwardObj end

function helpers.getObj(text)
    local obj = makeObj()
    local isValid, errType, errTokenStr = obj:Validate()
    if not isValid then
        return nil, errType, errTokenStr
    end
    return obj, nil, nil
end

-- ══════════════════════════════════════════════════════════════════════════
-- Forwarded correlated returns: destructure then re-return
-- ══════════════════════════════════════════════════════════════════════════

-- When a tuple-union return is destructured into locals and then re-returned,
-- the locals have widened types (e.g. boolean instead of true/false).
-- This should NOT trigger grouped-return-mismatch.

---@class FilterData
---@field str string?

---@return (true, nil, nil)|(false, number, string?)
local function parseInner(str, data)
    if str == "" then
        return false, 1, "empty"
    end
    return true, nil, nil
end
_consume(parseInner)

---@return (true, nil, nil)|(false, number, string?)
local function parseOuter(str)
    local isValid, errType, errArg = parseInner(str, {})
    return isValid, errType, errArg
end
_consume(parseOuter)

-- Genuine mismatch still fires: swapped positions
---@return (true, nil, nil)|(false, number, string?)
local function parseBadSwap(str)
    local isValid, errType, errArg = parseInner(str, {})
    return errType, isValid, errArg
    --     ^ diag: grouped-return-mismatch
end
_consume(parseBadSwap)

-- Independently-assigned locals with widened types still warn
---@return (true, nil)|(false, string)
local function independentLocals()
    local ok = true
    local msg = "oops"
    return ok, msg
    --     ^ diag: grouped-return-mismatch
end
_consume(independentLocals)

-- Correlated multi-return through if-branch reassignment: variables that
-- are always multi-assigned together from correlated calls should not warn.
---@return (true success, number numA, number numB)
---|       (false, nil, nil)
local function multiReturnSource()
    if math.random() > 0.5 then
        return true, 1, 2
    end
    return false, nil, nil
end

---@return (true success, number numA, number numB)
---|       (false, nil, nil)
local function branchCorrelated()
    local success, a, b = multiReturnSource()
    if not success then
        success, a, b = multiReturnSource()
    end
    if not success then
        success, a, b = multiReturnSource()
    end
    return success, a, b
end
_consume(branchCorrelated)

-- ── Sibling narrowing skips reassigned variables ─────────────────────
-- When a multi-return sibling is reassigned, assert/narrowing on a
-- co-sibling must not overwrite the reassigned type with the original
-- multi-return's overload type.

---@return (...string) | (nil)
local function patternMatch(s, p)
    return s, p
end

local function parseOptional(input)
    local extra = nil
    if input == "x" then
        input, extra = patternMatch(input, "^(.+):(.+)")
        extra = tonumber(extra)
        assert(input)
    end
    return input, extra
end
local _ = parseOptional
-- `extra` is any because this file runs without stubs, so `tonumber` is unknown.
-- The `extra = tonumber(extra)` branch contributes an unknown type to the merge,
-- so the result is any (not nil) to avoid false-positive redundant-condition.
--        ^ hover: (local) function parseOptional(input)\n  -> string, any
