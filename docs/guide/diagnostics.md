# Diagnostics

wowlua-ls ships 80+ diagnostics covering type safety, annotation correctness, code quality, and WoW-specific checks. Each one is individually suppressible and configurable.

## How diagnostics work

Diagnostics run automatically as you type. They're grouped by severity:

- **Error**: syntax errors, and `safety-limit` when analysis of a file stopped early
- **Warning**: likely a bug or an annotation problem
- **Hint**: code quality suggestions, unused variables, style issues

Each diagnostic has a **code** (like `type-mismatch` or `unused-local`) that you use to suppress or configure it. This page covers the most common ones; see [All Diagnostics](/reference/diagnostics) for the complete list.

## Quick fixes

Many diagnostics offer **quick fixes** (code actions — the lightbulb / <kbd>Ctrl</kbd>+<kbd>.</kbd> in most editors). Every diagnostic also always offers the three suppression actions (disable on this line / for this line above / for this file), and codes with two or more fixable instances get a "Fix all in this file" batch action.

| Diagnostic | Quick fix |
| --- | --- |
| `undefined-global` | Add `local` declaration · Add to allowed **read** globals in `.wowluarc.json` |
| `create-global` | Add `local` declaration · Add to allowed **write** globals in `.wowluarc.json` |
| `undefined-field` / `inject-field` | Add `---@field` to the class |
| `missing-fields` | Fill required fields with placeholders |
| `missing-parameter` | Add a `nil` argument |
| `redundant-parameter` | Remove the extra argument(s) |
| `redundant-return` | Remove the redundant `return` |
| `redundant-value` / `redundant-return-value` | Remove the surplus value(s) |
| `not-precedence` | Add parentheses (around the comparison, or around `not`) |
| `count-down-loop` | Add an explicit `-1` step |
| `wrong-flavor-api` | Wrap in a `WOW_PROJECT_ID` flavor guard |
| `invalid-op` | Provide an `or 0` / `or ""` fallback for a possibly-nil operand |
| `secret-*` | Wrap the statement in a `canaccessvalue` guard (`canaccessallvalues` for several values) |
| type-mismatch family | Insert an `--[[@as T]]` cast |
| `unused-local` | Prefix the name with `_` |
| `incomplete-signature-doc` | Generate the missing `@param` / `@return` annotations |
| `trailing-space` | Remove the trailing whitespace |

The config-editing fixes (`undefined-global`, `create-global`) only appear when a `.wowluarc.json` governs the file. The `wrong-flavor-api` guard compares `WOW_PROJECT_ID` against one constant for each flavor that runs the code (your target flavors, minus any an enclosing guard rules out) and has the API: `WOW_PROJECT_MAINLINE` (Retail), `WOW_PROJECT_CLASSIC` (Classic Era), `WOW_PROJECT_CAMELOT` (Forever). It isn't offered when Classic is among them, since Classic spans several expansion constants. The `secret-*` guard is offered only when each flagged value is a name or field chain and the statement is a call, assignment, `if`, `while`, or `repeat` (not a `local` declaration or `return`).

## Suppressing diagnostics

### Inline

Suppress a diagnostic on the same line by appending `disable-line` at the end:

```lua
local unused = computeSomething() ---@diagnostic disable-line: unused-local
```

When the diagnostic lands on an annotation line itself (for example `class-shadows-builtin` on a `---@class`), append the directive to that same comment line:

```lua
---@class Frame ---@diagnostic disable-line: class-shadows-builtin
---@field extra string
```

### Previous line

```lua
---@diagnostic disable-next-line: unused-local
local unused = computeSomething()
```

### Per-block

```lua
---@diagnostic disable: create-global
MY_GLOBAL = true
OTHER_GLOBAL = false
---@diagnostic enable: create-global
```

### Per-project

In `.wowluarc.json`:

```json
{
  "diagnostics": {
    "disable": ["inject-field", "unused-local"]
  }
}
```

### LuaLS compatibility aliases

For compatibility with LuaLS suppress comments, these aliases are accepted:

| Alias | Maps to |
|---|---|
| `invisible` | `access-private`, `access-protected` |
| `param-type-mismatch` | `type-mismatch` |
| `return-type-mismatch` | `return-mismatch` |

## Type safety diagnostics

These catch type errors - the most valuable diagnostics for finding real bugs.

### `type-mismatch` <Badge type="warning" text="Warning" />

Argument type doesn't match the function's `@param` annotation:

```lua
---@param name string
function greet(name) end

greet(42) -- type-mismatch: expected string, got number
```

A function with `@overload`s is checked against the signature the call matches. A call that matches none is checked against the one with the fewest mismatched arguments, so an argument only another signature rejects isn't reported.

Where the game reads a string argument without regard to case, any casing is accepted: `frame:SetPoint("topleft")`, `CreateTexture(nil, "overlay")` and `GetInventorySlotInfo("MainHandSlot")` are fine. This covers anchor points, draw layers, frame strata, text justification, orientation, animation looping and types, click registrations, frame types and inventory slot names. Other string enums, such as blend modes and tooltip anchors, must match exactly. See [Case-insensitive aliases](/reference/annotations#case-insensitive-aliases).

### `return-mismatch` <Badge type="warning" text="Warning" />

Return type doesn't match the function's `@return` annotation:

```lua
---@return string
function getName()
    return 42 -- return-mismatch
end
```

### `field-type-mismatch` <Badge type="warning" text="Warning" />

Assignment to a field doesn't match its `@field` type:

```lua
---@class Config
---@field name string

---@type Config
local cfg = {}
cfg.name = 42 -- field-type-mismatch
```

### `assign-type-mismatch` <Badge type="warning" text="Warning" />

Reassignment doesn't match the variable's `@type` annotation:

```lua
---@type string
local x = "hello"
x = 42 -- assign-type-mismatch
```

### `generic-constraint-mismatch` <Badge type="warning" text="Warning" />

Generic argument doesn't satisfy the class constraint:

```lua
---@class Box<T: number|string>

---@type Box<boolean> -- generic-constraint-mismatch
local b = {}
```

The same check applies to constrained parameterized aliases (`@alias Name<T: Constraint> ...`):

```lua
---@class Frame
---@alias Wrapper<T: Frame> { value: T }

---@type Wrapper<number> -- generic-constraint-mismatch
local w = {}
```

### `param-constraint-mismatch` <Badge type="warning" text="Warning" />

A method marked `@requires T: Constraint` is called on a receiver whose class type parameter `T` doesn't satisfy the constraint:

```lua
---@class Toggle<T>
local Toggle = {}

---@requires T: boolean
function Toggle:Flip() end

---@type Toggle<string>
local label = {}
label:Flip() -- param-constraint-mismatch: Flip() requires `T` to be `boolean`, but it is `string`
```

Call the method only on receivers whose type argument satisfies the constraint (a `Toggle<boolean>` here), or widen the `@requires` constraint if the method works for other types too.

### `need-check-nil` <Badge type="warning" text="Warning" /> <Badge type="info" text="Off by default" />

Field/method access on a possibly-nil value:

```lua
---@param name string?
function greet(name)
    print(name:upper()) -- need-check-nil
end
```

A possibly-nil argument for a parameter that doesn't accept nil is reported here too, rather than as `type-mismatch`.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["need-check-nil"] }`

### `nil-index` <Badge type="warning" text="Warning" /> <Badge type="info" text="Off by default" />

Bracket-indexing a table with a key that may be `nil`. Writing to `t[nil]` is a runtime error (`table index is nil`):

```lua
local seen = {}

---@param name string?
local function markSeen(name)
    seen[name] = true -- nil-index: possibly-nil table key of type `string?`
end

markSeen("Thrall")
```

Check the key first (`if name then seen[name] = true end`), or declare the parameter non-optional if it never receives `nil`.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["nil-index"] }`

### `grouped-return-mismatch` <Badge type="warning" text="Warning" />

Return values don't match any declared tuple-union case:

```lua
---@return (string, number) | (nil, nil)
function example()
    return "hello", nil -- grouped-return-mismatch
end
```

## Argument diagnostics

### `missing-parameter` <Badge type="warning" text="Warning" />

Required argument not provided:

```lua
---@param a number
---@param b number
function add(a, b) end

add(1) -- missing-parameter: b
```

### `redundant-parameter` <Badge type="warning" text="Warning" />

Extra arguments beyond what the function accepts:

```lua
---@param x number
function single(x) end

single(1, 2) -- redundant-parameter
```

### `cannot-call` <Badge type="warning" text="Warning" />

Calling a value whose type is known to be non-callable:

```lua
---@type table
local tbl = {}
tbl() -- cannot-call: cannot call a value of type 'table'

---@type number
local n = 5
n() -- cannot-call
```

### `invalid-op` <Badge type="warning" text="Warning" /> <Badge type="info" text="Off by default" />

Arithmetic, concatenation, or a `<`/`>`/`<=`/`>=` comparison applied to incompatible types, or `#` applied to a value that has no length. Common when `+` is used instead of `..` for string concatenation:

```lua
error("Missing context: " + tostring(field))
-- invalid-op: cannot apply '+' to 'string' and 'string' (use '..' to concatenate)

local x = true + 1
-- invalid-op: cannot apply '+' to 'true' and 'number'

local count = 3
print(count > "5")
-- invalid-op: cannot apply '>' to 'number' and 'string'
```

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["invalid-op"] }`

## Return diagnostics

### `missing-return-value` <Badge type="warning" text="Warning" />

Return with fewer values than declared:

```lua
---@return string, number
function getInfo()
    return "hello" -- missing-return-value
end
```

### `missing-return` <Badge type="warning" text="Warning" />

Function with `@return` but no return statement on some paths:

```lua
---@param name string?
---@return string
function getName(name)
    if name then
        return name
    end
    -- missing-return (falls off without returning)
end
```

A function that ends in a call to `error()`, or to a function tagged [`@noreturn`](/reference/annotations#metadata-annotations), doesn't fall off the end. Falling off the end is fine when every return is optional (`string?`) or variadic (`...T`), including a callback whose returns come from the parameter it's passed to (`xpcall(function() … end, handler)`).

### `redundant-return-value` <Badge type="warning" text="Warning" />

Returning more values than declared:

```lua
---@return string
function getName()
    return "hello", 42 -- redundant-return-value
end
```

### `multi-return-projection` <Badge type="warning" text="Warning" />

A call whose return type is `returns<F>` isn't assigned to one variable per return value, while the function given as `F` has more than one. Only `F`'s first return value carries through the projection, so when the call's values are passed on, as in a `return`, the others lose their types:

```lua
---@generic F
---@param fn F
---@return returns<F>
local function run(fn)
    return fn()
end

---@return boolean, string
local function tryLoad()
    return false, "not ready"
end

local function load()
    return run(tryLoad) -- multi-return-projection
end

local ok, err = load() -- err: unknown type
print(ok, err)
```

Assigning the call to one variable per return value types each of them, so `local ok, err = run(tryLoad)` followed by `return ok, err` fixes it, as does annotating the wrapper (`---@return boolean, string` on `load`).

### `implicit-nil-return` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

Bare `return` in a function with all-optional `@return` types:

```lua
---@param loaded boolean
---@return string?
function maybeName(loaded)
    if not loaded then return end -- implicit-nil-return
    return "name"
end
```

## Global and field diagnostics

### `undefined-global` <Badge type="warning" text="Warning" />

Reference to an unresolved global name:

```lua
print(MyUnknownGlobal) -- undefined-global
```

Suppress with `globals.read` in `.wowluarc.json` for known external globals. Dynamic global patterns like `_G["PREFIX" .. key] = value` are detected automatically: reads matching the prefix won't trigger this diagnostic.

### `undefined-field` <Badge type="warning" text="Warning" />

Accessing a field that doesn't exist on a `@class`:

```lua
---@class Player
---@field name string

---@type Player
local p = {}
print(p.level) -- undefined-field
```

An anonymous table shape in an annotation lists all of its fields, so it is
checked the same way:

```lua
---@param opts {name: string, size?: number}
local function create(opts)
    print(opts.color) -- undefined-field
end
```

A field read used as a **defensive existence check** is not flagged - it is
probing whether the field exists, not assuming it does. This covers the left
operand of `and`/`or`, the condition of an `if`/`while`, and the access that such
a guard protects:

```lua
local nodeID = button.GetNodeID and button:GetNodeID() -- no undefined-field
if frame.SetBackdrop then
    frame:SetBackdrop(nil) -- guarded by the condition: no undefined-field
end
local cache = obj.Custom or obj.Fallback -- the `or` fallback idiom
```

A deeper access on a now-known field is still checked, so genuine typos are not
hidden: `if obj.cfg then obj.cfg.typo end` still flags `typo`.

An intersection type declared on a variable (`---@type`, `---@param`, or an
`--[[@as]]` cast) is checked against all of its members:

```lua
---@type Frame & {test: boolean}
local frame = CreateFrame("Frame")
print(frame.test)   -- no undefined-field
frame:NonExisting() -- undefined-field
```

A frame created from a template (`CreateFrame("Frame", nil, nil, "BackdropTemplate")`)
or returned by `Mixin()` has an intersection type too, but is not checked: such
frames commonly receive members at runtime from XML key values and template
scripts.

### `inject-field` <Badge type="tip" text="Hint" />

Setting a field not declared on a `@class`:

```lua
---@class Player
---@field name string

---@type Player
local p = {}
p.level = 10 -- inject-field
```

### `duplicate-set-field` <Badge type="warning" text="Warning" />

A `@class` field is overwritten before anything reads its previous value, so the first value is thrown away. Usually a copy-paste slip where the second line meant another field:

```lua
---@class Point
---@field x number
---@field y number

---@param px number
---@param py number
---@return Point
local function makePoint(px, py)
    local p = { x = 0, y = 0 } --[[@as Point]]
    p.x = px
    p.x = py -- duplicate-set-field: field 'x' already set on 'Point'
    return p
end

print(makePoint(1, 2).y)
```

Fix the field name, or delete the assignment that's overwritten. Only writes separated by nothing but assignments to other tables' fields are reported, and not when one of those assignments, or the second write itself, reads the field (`q.z = p.x`, `p.x = p.x + 1`) or uses the table (`q.z = p`).

### `create-global` <Badge type="warning" text="Warning" />

Creating a global variable (assignment or function definition without `local`):

```lua
MyGlobal = true -- create-global
function GlobalFunc() end -- create-global
```

Suppress with `globals.write` in `.wowluarc.json`.

### `missing-fields` <Badge type="warning" text="Warning" />

Missing required fields when constructing a `@class` table:

```lua
---@class Config
---@field name string
---@field debug boolean

---@type Config
local cfg = { name = "test" } -- missing-fields: debug
```

### `duplicate-index` <Badge type="warning" text="Warning" />

The same key appears twice in one table constructor. Only the last value is kept:

```lua
local defaults = {
    width = 100,
    height = 50,
    width = 200, -- duplicate-index: duplicate field 'width'
}

print(defaults.width, defaults.height)
```

Named keys (`width = …`) and string keys in brackets (`["width"] = …`) are both checked. Remove the entry you don't want.

## Annotation diagnostics

### `invalid-class-parent` <Badge type="warning" text="Warning" />

Inheriting from a primitive or literal type instead of a class:

```lua
---@class Nums : number      -- invalid-class-parent
---@class Lit : "foo"        -- invalid-class-parent
---@class Union : 1 | 2 | 3  -- invalid-class-parent
```

### `undefined-doc-class` <Badge type="warning" text="Warning" />

Undefined parent in `@class Foo : Parent`:

```lua
---@class Child : NonexistentParent -- undefined-doc-class
```

### `undefined-doc-name` <Badge type="warning" text="Warning" />

Undefined type name in any annotation:

```lua
---@param x NonexistentType -- undefined-doc-name
function foo(x) end
```

A missing type marked optional (`NonexistentType?`) types its value `any` (`any?` for a `@param`), so the values passed or assigned to it aren't type-checked.

### `unknown-cast-variable` <Badge type="warning" text="Warning" />

`@cast` names a variable that isn't in scope, so the cast has no effect:

```lua
local parent = frame:GetParent()
---@cast parnet Frame -- unknown-cast-variable (typo: should be 'parent')
```

### `undefined-doc-param` <Badge type="warning" text="Warning" />

`@param` name doesn't match any function parameter:

```lua
---@param nme string -- undefined-doc-param (typo: should be 'name')
function greet(name) end
```

### `duplicate-doc-param` / `duplicate-doc-field` / `duplicate-doc-alias` <Badge type="warning" text="Warning" />

Duplicate annotation declarations.

### `circle-doc-class` <Badge type="warning" text="Warning" />

Circular inheritance chain:

```lua
---@class A : B
---@class B : A -- circle-doc-class
```

### `malformed-annotation` <Badge type="warning" text="Warning" />

Unknown or incomplete `---@` annotation, or a type nested more than 64 levels deep (`fun(a: fun(b: …))`), which reads as `any` past that depth.

### `unknown-diag-code` <Badge type="warning" text="Warning" />

Unknown code in `@diagnostic` directives.

### `doc-field-no-class` <Badge type="warning" text="Warning" />

A `@field` that isn't in the same comment block as a `@class` (or `@enum`), so it belongs to no class and is ignored. The `---@field` line is reported:

```lua
---@field name string
local settings = { name = "default" }

print(settings.name)
```

Put the `@class` line at the top of the block. A blank line ends a comment block, so a `@field` separated from its `@class` by one is reported too.

### `doc-func-no-function` <Badge type="warning" text="Warning" />

A function annotation (`@param`, `@return`, `@overload`, `@generic`, `@nodiscard`, `@deprecated`, …) that isn't attached to a function, so it has no effect. Typically the annotation was left behind when code moved. Here the `---@param` line is reported, since it sits above a variable rather than above `log`:

```lua
---@param msg string
local prefix = "[MyAddon] "

local function log(msg)
    print(prefix .. msg)
end

log("loaded")
```

Move the annotation to the comment block directly above the function it describes (`local function`, `function M.name`, `M.name = function`, or a function passed as a call argument). `@overload`, `@deprecated`, and `@constructor` are also allowed in a `@class` block, and `@param` in an `@event` block.

### `nil-table-key` <Badge type="warning" text="Warning" />

A `table<K, V>` type whose key type includes `nil`. A Lua table can't have a `nil` key, so the annotation describes a table that can't exist. The annotation line is reported:

```lua
---@type table<string?, number>
local scores = {}

scores.Thrall = 10
```

Drop the `?` from the key type (`table<string, number>`). If lookups may use a missing key, guard the key where you index instead. Checked in `@type`, `@param`, `@return`, `@overload`, `@field`, `@alias`, and `@class Name : table<K, V>`.

### `mixed-enum-values` <Badge type="warning" text="Warning" />

An `@enum` whose values aren't all numbers or all strings. An enum is compatible with `number` or with `string`, depending on its values, and can't be both. The `---@enum` line is reported:

```lua
---@enum Quality
local Quality = {
    Common = 1,
    Rare = "rare",
}

print(Quality.Common)
```

Make the values all one type. If what you need is the set of keys and the values are data, use [`@enum (key)`](/guide/classes#key-based-enums-enum-key), which this check doesn't apply to.

### `redundant-class-generic` <Badge type="warning" text="Warning" />

A method on a generic class redeclares the class's type parameter with `@generic`, or declares `@param self` with it. Both are redundant: the class's `T` is already in scope in its methods' annotations. Here the `---@generic T` line is reported:

```lua
---@class Stack<T>
local Stack = {}

---@generic T
---@param value T
function Stack:Push(value) end
```

Delete the `@generic` line (and any `@param self Stack<T>`).

### `duplicate-constructor` <Badge type="warning" text="Warning" />

A `@class` block names more than one constructor. Each `@constructor` line after the first is reported:

```lua
---@class Widget
---@constructor New
---@constructor Create
local Widget = {}

function Widget:New() end
function Widget:Create() end
```

A class has one constructor. Keep the `@constructor` line for the method that initializes instances.

### `constructor-return` <Badge type="warning" text="Warning" />

A constructor has a `@return` annotation other than `@return self`. A `@constructor` method initializes `self`, and calling the class (`Widget(...)`) produces an instance of the class, so a declared return type contradicts it:

```lua
---@class Widget
---@field name string
local Widget = {}

---@constructor
---@param name string
---@return boolean
function Widget:Init(name) -- constructor-return
    self.name = name
    return true
end
```

Remove the `@return` line, or write `@return self` for a constructor that returns the instance. A subclass method that overrides an inherited constructor is checked too.

### `builds-field-not-self` <Badge type="warning" text="Warning" />

A [`@builds-field`](/guide/builder-pattern) method declares `@return ClassName` instead of `@return self`. The builder pattern carries the fields added so far through `self`, so returning the plain class type loses them:

```lua
---@class QueryBuilder
local QueryBuilder = {}

---@param name string
---@builds-field 1 string
---@return QueryBuilder
function QueryBuilder:AddColumn(name) -- builds-field-not-self
    return self
end
```

Change the return annotation to `@return self`.

### `return-self-class-name` <Badge type="tip" text="Hint" />

A method returns `self` but its annotation names the class (`@return ClassName`) instead of `@return self`:

```lua
---@class TextBuffer
local TextBuffer = {}

---@param text string
---@return TextBuffer
function TextBuffer:Append(text) -- return-self-class-name
    print(text)
    return self
end
```

With `@return self`, a call on a subclass instance returns the subclass type, so chained calls keep its fields and methods. It's only reported when the method actually returns bare `self` somewhere; a method returning another instance of the class (`return self.parent`) is left alone.

### `incomplete-signature-doc` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

A function has some `@param`/`@return` annotations but not all of them: a parameter without `@param`, or a function that returns a value without `@return`:

```lua
---@param name string
local function greet(name, greeting) -- incomplete-signature-doc (on `greeting`)
    print(greeting .. ", " .. name)
end

greet("Jaina", "Hello")
```

Functions with no annotations at all aren't reported (see `missing-param-annotation` for those). The quick fix generates the missing annotations.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["incomplete-signature-doc"] }`

### `missing-param-annotation` / `missing-return-annotation` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

A function other files can call has a parameter without `@param` (`missing-param-annotation`, on the parameter), or returns a value without `@return` (`missing-return-annotation`, on the `function` keyword). Unlike `incomplete-signature-doc`, these fire on functions with no annotations at all:

```lua
---@class Inventory
---@field items table<number, number>
local Inventory = { items = {} }

function Inventory:Count(itemID) -- missing-param-annotation, missing-return-annotation
    return self.items[itemID] or 0
end
```

Only functions reachable from other files are checked: globals, and functions on a global table, a `@class`, or the addon namespace. `local function`s, anonymous functions, and functions on a table that never leaves its file are skipped. See the [reference](/reference/diagnostics#missing-param-annotation-missing-return-annotation) for the full rules.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["missing-param-annotation", "missing-return-annotation"] }`

## Code quality diagnostics

### `unused-local` <Badge type="tip" text="Hint" />

Unreferenced local variable. An unused local function (`local function f()` or `local f = function() end`) reports `unused-function` instead.

### `unused-function` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

A function (global, method, or local) that nothing in the workspace references. Enable with `"diagnostics": { "enable": ["unused-function"] }` in `.wowluarc.json`. See the [reference](/reference/diagnostics#unused-function) for what counts as a reference.

### `unused-vararg` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

A function declares `...` but its body never uses it:

```lua
local function log(msg, ...) -- unused-vararg
    print(msg)
end

log("loaded", 1, 2)
```

Remove the `...`: Lua drops extra arguments to a function without one, so callers don't need to change. A `...` inside a nested function belongs to that function, so it doesn't count as a use.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["unused-vararg"] }`

### `redefined-local` <Badge type="warning" text="Warning" />

Same-scope local variable redefinition.

### `shadowed-local` <Badge type="tip" text="Hint" />

Local variable shadows a variable from an outer scope. Fires for `local` declarations, for-loop variables, and function parameters. Suppressed for `_`-prefixed names.

### `redundant-value` <Badge type="warning" text="Warning" />

An assignment has more values than variables. The extra values are evaluated and dropped:

```lua
local width, height = 100, 50, 25 -- redundant-value: 3 value(s) assigned to 2 variable(s)

print(width, height)
```

Remove the extra value, or add the variable it was meant for. The quick fix removes the surplus values.

### `unbalanced-assignments` <Badge type="warning" text="Warning" />

An assignment has more variables than values, so the last variables get `nil`. Also reported when the last value is a call that returns fewer values than the variables it fills:

```lua
local x, y, z = 1, 2 -- unbalanced-assignments: 3 variable(s) but only 2 value(s)

---@return number, number
local function cursorPosition()
    return 0, 0
end

local cx, cy, scale = cursorPosition() -- unbalanced-assignments

print(x, y, z, cx, cy, scale)
```

Supply the missing value, writing `nil` if that's intended (`local x, y, z = 1, 2, nil`), or drop the extra variable. `local a, b` with no values at all isn't reported.

### `redundant-or` / `redundant-and` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

An `or` whose left side is never falsy, so its right side never runs (`redundant-or`), or an `and` whose left side is never truthy (its right side never runs) or never falsy (the `and` does nothing) (`redundant-and`):

```lua
---@param options table
---@param count number
local function configure(options, count)
    options = options or {} -- redundant-or: left side is always truthy (`table`)
    return count and count > 0 -- redundant-and: left side is always truthy (`number`)
end

print(configure({}, 1))
```

Either the fallback is dead code, or the annotation is wrong: if callers may pass `nil`, declare the parameter optional (`table?`). The `x and y or z` idiom isn't reported for its `or`.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["redundant-or", "redundant-and"] }`

### `redundant-condition` <Badge type="tip" text="Hint" /> <Badge type="info" text="Off by default" />

An `if`, `elseif`, `while`, or `repeat … until` condition that is always true or always false:

```lua
---@param frame Frame
---@param level number
local function refresh(frame, level)
    if frame then -- redundant-condition: condition is always truthy (`Frame`)
        frame:Show()
    end
    if level == "max" then -- redundant-condition: a number never equals a string
        frame:Hide()
    end
end

refresh(UIParent, 1)
```

As with `redundant-or`, the condition is either dead code or a sign the annotation is wrong. `while true do` and `repeat … until false` aren't reported. See the [reference](/reference/diagnostics#redundant-condition) for every pattern it detects.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["redundant-condition"] }`

### `unreachable-code` / `code-after-break` <Badge type="tip" text="Hint" />

Code after `return` or `break`.

### `deprecated` <Badge type="warning" text="Warning" />

Call to a function marked `@deprecated`.

### `discard-returns` <Badge type="warning" text="Warning" />

Ignoring the return value of a `@nodiscard` function.

### `not-precedence` <Badge type="tip" text="Hint" />

`not x < y` parses as `(not x) < y`, which is almost certainly not what you meant.

### `count-down-loop` <Badge type="warning" text="Warning" />

Numeric for-loop step direction doesn't match start/end:

```lua
for i = 10, 1 do -- count-down-loop: needs step -1
    print(i)
end
```

## Style diagnostics

### `empty-block` <Badge type="tip" text="Hint" />

Empty `if`/`while`/`for`/`repeat` body. Suppressed if the body contains a comment.

### `redundant-return` <Badge type="tip" text="Hint" />

Bare `return` as the last statement of a function's top block.

### `trailing-space` <Badge type="tip" text="Hint" />

Line ends with whitespace.

## WoW-specific diagnostics

### `wrong-flavor-api` <Badge type="warning" text="Warning" />

API call not available in all declared project flavors. See [Flavor Filtering](/guide/flavor-filtering).

### `secret-arithmetic` / `secret-comparison` / `secret-condition` / `secret-table-key` / `secret-argument` / `secret-access` <Badge type="warning" text="Warning" />

Retail 12.x only. Flags operations that error when a value is secret: arithmetic, comparisons (including numeric `for` bounds), testing a secret boolean, using it as a table key, passing it to an API that rejects secrets from addon code (most of the API, `math.*` included), and indexing it (`name:upper()` included), calling it, or taking its length. Guard with `canaccessvalue` or `issecretvalue`. See [Secret Values](/guide/secrets).

### `access-private` / `access-protected` <Badge type="warning" text="Warning" />

Accessing a private or protected field from outside its visibility scope.

### `unknown-callback-event` <Badge type="warning" text="Warning" /> <Badge type="info" text="Off by default" />

An event name passed to a callback registry's `RegisterCallback`, `TriggerEvent`, or similar method that the registry never declared with `GenerateCallbackEvents`. Usually a typo in the event name:

```lua
local _, ns = ...

ns.Events = CreateFromMixins(CallbackRegistryMixin)
ns.Events:OnLoad()
ns.Events:GenerateCallbackEvents({ "ItemAdded", "ItemRemoved" })

ns.Events:RegisterCallback("ItemAded", function() end) -- unknown-callback-event
```

Correct the name, or add it to the `GenerateCallbackEvents` list. Event names complete inside the string, so picking from the completion list avoids the typo. Only string literals are checked, and a registry whose event list can't be fully resolved isn't checked at all. See [`@callback-event-arg`](/reference/annotations#callback-event-arg-n) for which registries are recognized.

Enable in `.wowluarc.json`: `"diagnostics": { "enable": ["unknown-callback-event"] }`

### `class-shadows-builtin` <Badge type="warning" text="Warning" />

A workspace `@class` with its own `@field`s uses the name of a built-in WoW API class. Its fields are merged into the built-in class, so every value of that type appears to have them: with this declaration, `CreateFrame("Button").label` reads as a `string` anywhere in the workspace, though no real button has one. The `---@class` line is reported:

```lua
---@class Button
---@field label string
---@field onClick fun()
```

Rename the class (`MyAddonButton`). Declaring a built-in name with no `@field`s, as mixins and frame-typing idioms do, isn't reported. If you mean to extend the built-in type, suppress it on the `@class` line with `---@diagnostic disable-line: class-shadows-builtin`.

## Analysis limits

### `safety-limit` <Badge type="danger" text="Error" />

Analysis of the file stopped early because it hit an internal limit, so some types and diagnostics in the file may be missing. It's reported at the top of the file, except for an expression chained about 10,000 operations long (`a + b + c …`, `t.a.b.c…`) or code nested several hundred levels deep, which is reported where it's cut off and isn't analyzed past that point. These limits are far beyond hand-written code, so there's no short example; generated files are what reach them.

Split the long expression or deep nesting into smaller pieces. For generated data you don't need checked, move the file into a [`library`](/guide/configuration#library) directory, or disable the code for the file with `---@diagnostic disable: safety-limit` at the top.

## Strict typing diagnostics <Badge type="tip" text="Hint" />

These are off by default. They mark every value whose type is unknown (no type at all, `any`, or `any?`), so you can find the gaps in your type coverage:

| Code | Fires on |
|---|---|
| `unknown-param-type` | A parameter, including `_` and `self`, or a reassignment of one |
| `unknown-return-type` | A returned value, even in a function with an `@return` annotation, or a file's annotated return value |
| `unknown-local-type` | A `local`, `for`, or global variable, or a reassignment of one |
| `unknown-field-type` | A class field's assigned value, or its `---@field` type |

An explicit `any` annotation (`---@param x any`, `---@return any`, `---@type any` on a declaration, `---@field name any`) is reported as "is annotated `any`".

Enable in `.wowluarc.json`:

```json
{
  "diagnostics": {
    "enable": ["unknown-param-type", "unknown-return-type"]
  }
}
```
