-- Regression: pcall's `(true, returns<F>) | (false, string)` tuple-union with
-- sibling narrowing must read EACH call's own generic binding `F`, not the most
-- recent sibling call's. A `local status` redeclared (one shared symbol,
-- versioned) across several `status, x = pcall(...)` lines used to make an
-- earlier call's result inherit a LATER call's `returns<F>` — e.g. `decoded`
-- (from `pcall(decode, ..)`, returns string) was mistyped `table?` (the return
-- of the unrelated `pcall(deser, ..)` below it), producing a false
-- type-mismatch when passed back into a string-typed callee.
-- Fixed in analysis/resolve.rs::find_generic_subs_from_inner (match the sibling
-- FunctionCall whose callee == this OverloadNarrow's func_expr).
---@diagnostic disable: redefined-local, unused-local, unreachable-code

---@param s string
---@return string
local function decode(s) return s end

---@param s string
---@return table?
local function deser(s) return nil end

local function importData(input)
  local data
  if input == "{" then
    local status
    status, data = pcall(deser, input)
  else
    local status, decoded = pcall(decode, input)
    if not status then error("bad") return end
    local probe = decoded
--                ^ hover: (local) decoded: string
    -- `decoded` stays `string` (returns<decode>), not `table?` (returns<deser>
    -- from the `data` pcall below); passing it to `decode` is then clean.
    local status, decompressed = pcall(decode, decoded)
    if not status then error("bad") return end
    status, data = pcall(deser, decompressed)
  end
  return data
end

-- ── Values read from a sibling narrowed late ────────────────────────────────
-- A function that only passes the call on gets its cases once the call resolves; what
-- reads a sibling then follows its narrowing.
---@return number, boolean
---@diagnostic disable-next-line: missing-return
local function psnPlain() end
local function psnSafe() return pcall(psnPlain) end

local lateOk, late, lateFlag = psnSafe()
local before = late
--    ^ hover: (local) before: number | string
if lateOk then
    local copy, flag = late, lateFlag
    --    ^ hover: (local) copy: number
    --          ^ hover: (local) flag: boolean
    local again = copy
    --    ^ hover: (local) again: number
    local held = { value = late }
    local fromTable = held.value
    --    ^ hover: (local) fromTable: number
    ---@param n number
    local function needsNumber(n) return n end
    print(copy + 1, needsNumber(copy), needsNumber(fromTable))
else
    local err = late
    --    ^ hover: (local) err: string
    print(err)
end
print(late)
--    ^ hover: (local) late: number | string
if not lateOk then return end
local after = late
--    ^ hover: (local) after: number
print(before, after)

-- So do the callers of a function returning such a value.
local function psnGet()
    local ok, value = psnSafe()
    if ok then
        local copy = value
        return copy
    end
    return 0
end
local got = psnGet()
--    ^ hover: (local) got: number
local function psnOuter() return psnGet() end
local gotOuter = psnOuter()
--    ^ hover: (local) gotOuter: number
print(got, gotOuter)

-- A call keeps the type its function returns where that reads one of several values.
local function psnTrimmed(list)
    for i = #list, 1, -1 do print(list[i]) end
    return list
end
local psnFirst, psnSecond
local function psnSplit(raw)
    psnFirst, psnSecond = strsplit(",", raw)
    ---@diagnostic disable-next-line: undefined-global
    return psnTrimmed(PsnUnknownBuild(psnSecond, psnFirst))
end
local function psnNone(event) print(event) end
local function psnRecord(event, raw)
    if event == "a" then
        return psnNone(event)
    end
    if event == "b" then
        return psnSplit(raw)
    end
end
local function psnUse(event, raw)
    local entry = psnRecord(event, raw)
    --    ^ hover: (local) entry: table?
    return entry
end
print(psnUse)

-- ── Type arguments of a case's value ────────────────────────────────────────
---@class PsnRow
---@field name string
---@class PsnOther
---@field name number
---@class PsnBox<T>
local PsnBox = {}
---@generic K: keyof T
---@param key K
---@return T[K]
---@diagnostic disable-next-line: missing-return
function PsnBox:Get(key) end
---@return self
---@diagnostic disable-next-line: missing-return
function PsnBox:Same() end

---@return (true, PsnBox<PsnRow>) | (false, string)
---@diagnostic disable-next-line: missing-return
local function psnOpen() end
local openOk, box = psnOpen()
if openOk then print(box) end
--                   ^ hover: (local) box: PsnBox<PsnRow>
if openOk then
    local name = box:Get("name")
    --    ^ hover: (local) name: string
    print(name)
end

-- Each case has its own.
---@return (true, PsnBox<PsnRow>) | (false, PsnBox<PsnOther>)
---@diagnostic disable-next-line: missing-return
local function psnBoth() end
local bothOk, either = psnBoth()
if bothOk then
    local name = either:Get("name")
    --    ^ hover: (local) name: string
    print(name)
else
    local name = either:Get("name")
    --    ^ hover: (local) name: number
    print(name)
end

---@generic T
---@param value T
---@return (true, PsnBox<T>) | (false, string)
---@diagnostic disable-next-line: missing-return
local function psnMake(value) end
---@type PsnRow
local psnRow = { name = "a" }
local makeOk, made = psnMake(psnRow)
if makeOk then
    local name = made:Get("name")
    --    ^ hover: (local) name: string
    print(name)
end

---@type PsnBox<PsnRow>
local psnRows
---@type PsnBox<PsnOther>
local psnOthers
local sameOk, same = pcall(psnRows.Same, psnRows)
if sameOk then
    local name = same:Get("name")
    --    ^ hover: (local) name: string
    print(name)
end

-- Through a function that only passes the call on.
local function psnOpenSafe() return psnOpen() end
local viaOk, via = psnOpenSafe()
if viaOk then
    local name = via:Get("name")
    --    ^ hover: (local) name: string
    print(name)
end
local function psnSameSafe() return pcall(psnRows.Same, psnRows) end
local viaOk2, via2 = psnSameSafe()
if viaOk2 then
    local name = via2:Get("name")
    --    ^ hover: (local) name: string
    print(name)
end

-- Nothing tells which of two an inferred case has.
local function psnEither(flag)
    if flag then return true, psnRows end
    return false, psnOthers
end
local eitherOk, unsure = psnEither(1)
if eitherOk then print(unsure) end
--                     ^ hover: (local) unsure: PsnBox {
