# Generics

Generic type parameters let you write functions and classes that work with any type while preserving type information through calls.

## Generic functions

Declare type parameters with `@generic`:

```lua
---@generic T
---@param value T
---@return T
function identity(value) return value end

local s = identity("hello") -- s: string
local n = identity(42)       -- n: number
```

The LS infers `T` from the argument and propagates it to the return type.

### Constrained generics

Restrict a type parameter to a specific class or type:

```lua
---@generic T: Frame
---@param frame T
---@return T
function configure(frame)
    frame:SetPoint("CENTER")
    return frame
end

local f = configure(CreateFrame("Frame")) -- T is Frame
configure("not a frame") -- generic-constraint-mismatch: string doesn't satisfy Frame
```

### Multiple type parameters

```lua
---@generic K, V
---@param key K
---@param value V
---@return table<K, V>
function makePair(key, value)
    return { [key] = value }
end
```

### Backtick annotations (`` `T` ``)

When a parameter is a string literal that names a class, use backticks to resolve it as a type:

```lua
---@generic T
---@param name `T`
---@return T
function CreateObject(name) return {} end

local dog = CreateObject("Dog") -- T resolves to the Dog class
```

This is how WoW's `CreateFrame` works. The first argument is a string like `"Frame"` or `"Button"`, and the return type matches.

Because the string literal names a type, typing inside the quotes offers **class-name completions**. When the generic is constrained, only classes that satisfy the constraint are suggested:

```lua
---@class Element
---@class ToggleElement : Element
---@class SliderElement : Element

---@generic T: Element
---@param elementType `T`
---@return T
function New(elementType) end

New("")  -- suggests Element, SliderElement, ToggleElement - but never an unrelated class
```

## Parameterized classes

Classes can declare type parameters that their methods and fields reference, without redeclaring them with `@generic`:

```lua
---@class Container<T>
---@field items T[]
local Container = {}

---@param item T
function Container:Add(item) end

---@return T
function Container:Get() end
```

When a value is typed with a concrete parameter, fields and methods resolve accordingly:

```lua
---@type Container<string>
local names = {}

names:Add("Arthas")     -- T is string
local n = names:Get()   -- n: string
names.items             -- string[]
```

### Type argument checking

When an argument and parameter are the same parameterized class (or the argument is
a subclass that gives it type arguments, e.g. `Child<T> : Parent<T>`), the type
arguments are compared too, not just the class itself. The same goes for a returned
value and its `@return`:

```lua
---@param c Container<boolean>
local function wantBool(c) end

---@type Container<number>
local nums = {}
wantBool(nums)   -- type-mismatch: expected Container<boolean>, got Container<number>
```

Every non-nil member of a union type argument must be compatible:
`Container<boolean?>` passes as a `Container<boolean>`, but
`Container<boolean | number>` warns.

A class or table shape used as a type argument is compared by its fields. It matches
if it has every field of the declared one, with a compatible type, whatever the
class is called. Extra fields are fine, and so is leaving out an optional one. The
warning names the fields that differ:

```lua
---@class ItemRow
---@field item string

---@class BagRow : ItemRow
---@field bags number

---@param rows Container<BagRow>
local function show(rows) end

---@type Container<ItemRow & {bags: number, note: string}>
local withBags
show(withBags)

---@type Container<ItemRow>
local items
show(items)      -- type-mismatch: ...; missing field: 'bags'
```

With a builder method that [adds to a row type](/guide/builder-pattern#adding-to-a-row-type),
a function can declare the fields it needs and accept any query that has them.

Type arguments aren't compared when the class is declared through an `@alias`
(`---@alias BagRows Container<BagRow>`), or when the call matches an `@overload`.

### Inferring from a type argument

A `@generic` used as a type argument of a parameter's class is inferred from the argument's own type argument, in any position:

```lua
---@class PriceRow
---@field itemString string
---@field price number

---@class Table<T>
---@class Map<K, V>

---@generic U
---@param tbl Table<U>
---@return U
local function FirstRow(tbl) end

---@generic V
---@param map Map<any, V>
---@return V
local function AnyValue(map) end

---@type Table<PriceRow>
local prices
---@type Map<string, number>
local counts

local row = FirstRow(prices)   -- row: PriceRow
local count = AnyValue(counts) -- count: number
```

It also works for a class that inherits the parameter's class, such as `---@class PriceTable : Table<PriceRow>`.

The class can also be part of a larger type, in the parameter (`Table<U>[]`, `table<string, Table<U>>`, `Table<Table<U>>`) and in the argument. A `Table<PriceRow>` keeps its type argument in a list, map, record or callback:

```lua
---@type Table<PriceRow>[]
local tables

local first = FirstRow(tables[1]) -- first: PriceRow
```

An element of a list holding a `Table<PriceRow>` and a `Table<BagRow>` is a plain `Table`, since it could be either.

With `@return self<...>`, a method can combine the type it infers with its receiver's:

```lua
---@class BagRow
---@field itemString string
---@field quantity number

---@class Query<T>
local Query = {}

---@generic U
---@param other Table<U>
---@param field string
---@return self<T & U>
function Query:InnerJoin(other, field) end

---@type Query<BagRow>
local query
local joined = query:InnerJoin(prices, "itemString") -- joined: Query<BagRow & PriceRow>
```

### Parameterized inheritance

A subclass that forwards its type parameters to a parameterized parent inherits the
parent's fields and methods with the parameter substituted, and is treated as a
subtype for type-argument comparison:

```lua
---@class Box<T>
---@field _value T
local Box = {}
---@return T
function Box:Get() return self._value end

---@class BoolBox<T> : Box<T>   -- forwards T to Box
local BoolBox = {}

---@type BoolBox<number>
local b = {}
local v = b:Get()   -- v: number  (inherited Box:Get with T = number)
```

### Type parameter constraints

```lua
---@class NumericBox<T: number|string>
local NumericBox = {}

---@type NumericBox<string>   -- OK
local a = {}

---@type NumericBox<boolean>  -- generic-constraint-mismatch
local b = {}
```

### `keyof` constraints and indexed access types {#keyof-constraints}

The `keyof T` constraint restricts a type parameter to the field names of another type. Combined with `T[K]` (indexed access), this lets you write functions where both the key and the return type are validated:

```lua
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

local n = getField(cfg, "name")    -- n: string
local v = getField(cfg, "value")   -- v: number
local e = getField(cfg, "enabled") -- e: boolean

getField(cfg, "bogus")  -- generic-constraint-mismatch: "bogus" is not a field of Config
```

The LS also provides string literal completions for keyof-constrained parameters - typing `getField(cfg, "")` will suggest `enabled`, `name`, `value`.

When `T` is an intersection (`A & B`), the fields of every member are valid keys.

This pattern is useful for WoW addon code that needs to safely access fields by name:

```lua
---@generic T, K: keyof T
---@param obj T
---@param method K
---@param ... any
function CallMethod(obj, method, ...)
    obj[method](obj, ...)
end
```

`T[K]` can be part of a larger type, such as `T[K]?`, `T[K][]` or `fun(): T[K]`. When the key isn't a string the LS can see (a variable holding any string), `T[K]` is `any`.

It is also unknown when nothing says what `T` is, such as calling `query:List("name")` on a plain `Query` rather than a `Query<Row>`: a method returning `T[K][]` then gives `any[]`.

#### Variadic keys {#variadic-keys}

With `@param ... K`, a function takes any number of keys, and a variadic return `...T[K]` gives one value for each of them, in order:

```lua
---@class Row
---@field itemString string
---@field quantity number

---@class Query<T>
local Query = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Query:GetMany(...) end

---@generic K: keyof T
---@param ... K
---@return fun(): number, ...T[K]
function Query:Iterator(...) end

---@type Query<Row>
local query

local quantity, itemString = query:GetMany("quantity", "itemString") -- number, string
for index, itemString in query:Iterator("itemString") do end         -- number, string

query:GetMany("quantity", "bogus") -- generic-constraint-mismatch: "bogus" is not a field of Row
```

Each key is validated and completed like a single one. Parameters and returns can come before the variadic ones. Without a variadic return, `K` stands for any of the keys: `@return T[K]` is `number | string` for the call above.

#### `keyof self`

Inside a method, `keyof self` resolves to the field names of the call's receiver. This avoids declaring a separate generic for the receiver type when the only thing you need is its key set:

```lua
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

w:Dispatch("Show")   -- ok
w:Dispatch("Hide")   -- ok
w:Dispatch("Nope")   -- generic-constraint-mismatch: "Nope" is not a method of Widget
```

`keyof self` only applies to method calls (`:` syntax): a direct function call where `self` is passed explicitly won't enforce the constraint.

`keyof self` / `keyof ClassName` is also usable directly as a parameter type (no generic needed); see [`keyof T`](/reference/annotations#keyof-t) in the annotation reference. That is how the built-in AceEvent-3.0 stub types its handler arguments, so `self:RegisterEvent("PLAYER_LOGIN")` navigates to and checks `self:PLAYER_LOGIN`.

### Bracket-index fields

Type parameters work in bracket-index field declarations:

```lua
---@class TypedMap<K, V>
---@field [K] V

---@type TypedMap<string, number>
local scores = {}
local val = scores["player1"] -- val: number
```

## Function-type projections

When a generic class wraps a function type, `params<F>` and `returns<F>` let methods reference the function's shape:

```lua
---@class EventRegistry<F>
local EventRegistry = {}

---@param key string
---@param ... params<F>
---@return returns<F>
function EventRegistry:Fire(key, ...) end
```

```lua
---@type EventRegistry<fun(name: string, count: number): boolean>
local reg = {}

local ok = reg:Fire("event", "hello", 5) -- ok: boolean
reg:Fire("event", 42, 5) -- type-mismatch: position 1 expects string
```

- `params<F>` is only valid in the vararg slot (`@param ... params<F>`)
- `returns<F>` resolves to F's return values: all of them when it is the last `@return` (`local ok, err = reg:Fire(...)` types both when F returns two values), only F's first when another `@return` follows it

### Projections in inline `fun()` return types

You can also use `params<F>` and `returns<F>` inside inline `fun()` type expressions. This is useful for function wrappers that transform signatures:

```lua
---@generic F
---@param func F
---@return fun(...: params<F>): string
local function wrapToString(func)
    return function(...)
        func(...)
        return ""
    end
end

---@param a number
---@param b string
---@return boolean
local function original(a, b) return true end

local wrapped = wrapToString(original)
-- wrapped is: fun(a: number, b: string): string
```

```lua
---@generic F
---@param func F
---@return fun(key: string): returns<F>
local function wrapKeyed(func)
    return function(key) return func(key) end
end
```

## Variadic generics {#variadic-generics}

A variadic generic parameter collects any number of excess arguments into an intersection type. Declare one with `...` prefix:

```lua
---@generic T, ...M
---@param object T
---@param ... any
---@return T & ...M
function Mixin(object, ...) end
```

The first argument binds `T`. All remaining arguments bind `...M` as an intersection:

```lua
---@class Draggable
local Draggable = {}
---@class Resizable
local Resizable = {}
---@class Scrollable
local Scrollable = {}

---@type Frame
local f = {}

local result = Mixin(f, Draggable, Resizable, Scrollable)
-- result: Frame & Draggable & Resizable & Scrollable
```

A variadic generic can also be the only generic parameter:

```lua
---@generic ...M
---@param ... any
---@return & ...M
function CreateFromMixins(...) end

local obj = CreateFromMixins(Draggable, Resizable)
-- obj: Draggable & Resizable
```

The leading `&` makes the return a single value, the intersection of the arguments; a bare `@return ...M` would be a [variadic return](/guide/multi-return#variadic-returns-return-t) instead.

An excess argument whose type isn't known contributes `any` (`Frame & any`), so the result isn't checked for members only that argument could provide.

## How inference works

The LS infers generic bindings from multiple sources:

1. **Direct argument types**: if `@param x T`, and you pass a `string`, T = string
2. **Structural matching**: `T[]` extracts T from an array's element type; `table<K,V>` extracts from map types
3. **Backtick resolution**: `` `T` `` resolves a string literal as a class name
4. **Function-type extraction**: `fun(): T` extracts T from a callback's return type
5. **Receiver type arguments**: for `@class Foo<T>`, calling a method on `---@type Foo<string>` binds T from the receiver

An unannotated parameter can become a generic of its function. This happens when nothing else types it and the function returns a call that binds a generic from it, such as `return Mixin(f, mixin)` or `Mixin(f, mixin); return f` (`mixin: T1`). Calls of the function then bind it from their argument, as if you had written `@generic`; a call that leaves the argument out gets the rest of the type (`Frame`).

A function marked `@stores-into N` types the list it stores into. When argument `N`, a `T[]` parameter, is a table created as `{}` and held in a local or a field, the arguments passed for the `T` parameters give it its element type. The built-in stubs mark `table.insert`, so `table.insert(list, item)` makes `list` an `Item[]`. Mark your own insert helpers the same way:

```lua
---@generic T
---@param list T[]
---@param value T
---@stores-into 1
local function Push(list, value) table.insert(list, value) end
```

Without the marker, a `(list: T[], value: T)` function such as a `contains` lookup binds `T` from the list and checks `value` against it.