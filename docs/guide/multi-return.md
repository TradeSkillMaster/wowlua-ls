# Multi-Return Functions

Lua functions can return multiple values, and WoW addon code uses this constantly: `pcall` returns `ok, result`, lookup functions return `value, error`. wowlua-ls can type the combinations a function returns, so checking one value narrows the others.

## Tuple-union returns

The tuple-union syntax declares that a function returns one of several specific combinations:

```lua
---@return (string name, number level) | (nil, nil)
function getPlayer(id)
    local player = findPlayer(id)
    if not player then return nil, nil end
    return player.name, player.level
end
```

Each parenthesized group is a **case**. The `|` separates cases. The LS derives per-position types from the union of all cases:

- Position 0: `string | nil`
- Position 1: `number | nil`

But it also knows the cases are correlated: when you narrow one position, the incompatible cases are filtered and the other positions narrow too.

### Labels

Names in the first tuple become labels for all cases, shown in hover and signature help. A case can continue on its own `---|` line:

```lua
---@return (string name, number level)
---      | (nil, nil)
```

### Per-case descriptions

Add trailing text after `)` to describe each case:

```lua
---@return (true ok, number value) success
---      | (false, string error) @ failure
```

The `@` prefix on the description is optional. Descriptions show in hover next to each case.

### Mismatched arity

Cases don't need the same number of positions. Shorter cases are implicitly nil-padded:

```lua
---@return (number uuid, ...any)
---      | (nil)
function getFields(n, ...)
    if n == 0 then return nil end
    return n, ...
end

local uuid, a, b = getFields(1, "x", "y")
if uuid then
    -- case 1 only: uuid is number, a and b are any
end
```

## Variadic returns (`@return ...T`)

When the last return annotation uses `...T`, it fills all remaining positions:

```lua
---@return number uuid
---@return ...any
function getStuff()
    return 1, "a", true, nil
end

local uuid, a, b, c = getStuff()
-- uuid: number, a: any, b: any, c: any
```

`T ...` means the same as `...T`. Both also work inside tuple-union cases, as in the [mismatched arity](#mismatched-arity) example above, and as the last return of a `fun(...)` type.

A function that returns one field per key it is given can type each of them: see [variadic keys](/guide/generics#variadic-keys).

## Number-literal cases

A tuple-union case can use a number literal (`0`, `-1`, `0xFF`) as a sentinel:

```lua
---@return (number total, string topAddon, number elapsed)
---      | (0, nil, nil)
function GetStats() end
```

The literal takes part in correlated narrowing: a numeric comparison against it
eliminates the case it discriminates:

```lua
local total, topAddon, elapsed = GetStats()
if total > 1 then
    -- `> 1` drops the `(0, nil, nil)` case (0 > 1 is false), so the
    -- correlated siblings narrow to their first-case types:
    -- topAddon: string   elapsed: number
end
```

## The `grouped-return-mismatch` diagnostic

When a function has tuple-union returns, the LS enforces that every `return` statement matches one of the declared cases:

```lua
---@param mode number
---@return (string, number) | (nil, nil)
function example(mode)
    if mode == 1 then
        return "hello", 42    -- OK: matches case 1
    elseif mode == 2 then
        return nil, nil       -- OK: matches case 2
    end
    return "hello", nil       -- warning: grouped-return-mismatch
end
```

The partial return `"hello", nil` doesn't match either case. It's likely a bug where you forgot to return the second value.

## Inline uses

Tuple-union works inside `fun()` types and `@alias` bodies:

```lua
---@alias ParseResult (true ok, number value) | (false, string error)

---@param cb fun(): (true, number) | (false, string)
function runCallback(cb) end

---@return ParseResult
function parse() end
```

## Single-tuple shorthand

A single tuple (no `|`) is shorthand for a labeled multi-return without correlation:

```lua
---@return (string firstName, number age)
function getPerson() end
```

This is equivalent to separate `@return` lines but more compact.

### Combine refactor

To convert existing multi-line `@return` annotations into the single-tuple shorthand,
place the cursor on any of the `@return` comment lines (or on the function definition)
and invoke the **"Combine into single-line tuple return"** code action. It rewrites

```lua
---@return boolean success
---@return number? numInvalidItems
---@return number? numChangedOperations
```

into

```lua
---@return (boolean success, number? numInvalidItems, number? numChangedOperations)
```

Per-position trailing descriptions are dropped, since the tuple shorthand carries only a type
and an optional name per position.

## Separate `@return` lines

A function's returns can also be written one `@return` line each, as in LuaLS, but not alongside tuple-union syntax on the same function: mixing the two is reported as `malformed-annotation`.

## Comma-separated returns

A single `@return` line may list several comma-separated types (LuaLS-style),
each with an optional name, equivalent to writing one `@return` line per value:

```lua
---@return string name, number level
function getInfo() end

---@return string, boolean   -- names are optional
function parse() end
```
