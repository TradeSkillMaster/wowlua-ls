# Builder Pattern

Some WoW addons define data schemas through method-chaining builders: each call adds a typed field, and a final call returns the accumulated type. wowlua-ls tracks these chains and gives you completion and type checking on the result.

## Basic builder

Three annotations power the builder pattern:

- `@builds-field <param_idx> <type>`: this method adds a field whose name is the string at parameter position `param_idx`
- `@return self`: the method returns the same receiver (for chaining)
- `@return built`: returns the accumulated type with all added fields

```lua
---@class Schema
local Schema = {}

---@param name string
---@builds-field 1 string
---@return self
function Schema:AddString(name) return self end

---@param name string
---@builds-field 1 number?
---@return self
function Schema:AddNumber(name) return self end

---@return built
function Schema:Build() return {} end
```

Now chain them:

```lua
local inst = Schema:AddString("label"):AddNumber("count"):Build()
inst.label -- string
inst.count -- number?
```

## Naming built types (`@built-name`)

By default, the built type inherits the schema's class name. Use `@built-name` to give it a custom name from a string argument:

```lua
---@built-name 1
---@return self
function Schema.Create(name) return Schema end
```

```lua
local MY_SCHEMA = Schema.Create("PlayerState")
    :AddString("name")
    :AddNumber("level")

local state = MY_SCHEMA:Build()
-- state has type PlayerState { name: string, level: number? }
```

The name `PlayerState` is registered globally. You can reference it in `@param` and `@type` annotations across files:

```lua
---@param state PlayerState
function process(state)
    print(state.name) -- completion works
end
```

The chain can be written anywhere in a file, including inside a function or a callback:

```lua
EventUtil.ContinueOnAddOnLoaded("MyAddon", function()
    private.state = Schema.Create("SavedState")
        :AddString("name")
        :Build()
end)
```

A function that starts another class's builder can name the type too. The chain continues with the methods of the class it returns:

```lua
---@param name string
---@built-name 1
---@return Schema
function Factory.Make(name) return Schema.Create(name) end

Factory.Make("FactoryState"):AddString("name"):Build()
```

The name has to be a string literal in the call. A name held in a variable isn't registered.

## Extending schemas (`@built-extends`)

Use `@built-extends` with `@built-name` to create a new type that inherits from the receiver's current built type:

```lua
---@param name string
---@built-name 1
---@built-extends
---@return self
function Schema:Extend(name) return self end
```

```lua
local BASE = Schema.Create("BaseState")
    :AddString("name")
    :AddNumber("level")

local CHILD = BASE:Extend("ChildState")
    :AddString("childField")

local inst = CHILD:Build()
inst.childField -- string (own field)
inst.name       -- string (inherited from BaseState)
inst.level      -- number? (inherited from BaseState)
```

## Lateinit fields (`T!`)

Builder fields support the `!` suffix for lateinit semantics:

```lua
---@generic T
---@param name string
---@param class T|`T`
---@builds-field 1 T!
---@return self
function Schema:AddDeferred(name, class) return self end
```

Fields created with `T!` allow nil assignment without `field-type-mismatch` but hover as non-nil. This is useful for object pools or lazy initialization patterns.

## `@class` overlays

A `@class` declaration with the same name as a `@built-name` type merges its `@field` annotations with the builder fields. Overlay fields take precedence:

```lua
---@class PlayerState
---@field name string
---@field computed string
```

This lets you declare computed or virtual fields that aren't part of the builder chain.

## Inheriting from a parent class

`@return built : ParentClass` adds a parent class to the built type:

```lua
---@class State
---@field GetValue fun(self, key: string): any

---@return built : State
function Schema:CreateState() return {} end

local state = Schema:AddString("name"):CreateState()
state.name             -- string (from builder)
state:GetValue("name") -- inherited from State
```

## Containers of the built type

`built` can also be used inside another type in `@return`, for a builder whose final call returns something that holds rows of the built type:

```lua
---@class Table<T>
local Table = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Table:GetMany(...) end

---@return Table<built>
function Schema:Commit() end

local db = Schema.Create("BagRow"):AddString("itemString"):AddNumber("quantity"):Commit()
-- db has type Table<BagRow>
local item, quantity = db:GetMany("itemString", "quantity") -- string, number?
db:GetMany("quantty") -- generic-constraint-mismatch
```

The fields belong to the row, not the table: `db.itemString` is an [`undefined-field`](/reference/diagnostics). (`@return built : Table` would put them on the table itself.) Any type works around it, such as `built[]`, `table<string, built>`, `built?` or `fun(): built`. A built type without a `@built-name` is shown by its fields: `Table<{itemString: string}>`.

A builder that differs between branches (`if x then schema = schema:AddString("a") else … end`) has the fields of all of them. One that may have fields the file doesn't show, such as a parameter, what a helper function returns, or one given a field whose name isn't a string literal, gives `Table<{itemString: string} & table>`: its known fields are typed, and other names are accepted.

### Adding to a row type

In `self<...>`, `built` lets a method add a field to an object that already has a row type. It includes the field the call itself adds:

```lua
---@class Query<T>
local Query = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function Query:First(...) end

---@generic V
---@param name string
---@param fieldType `V`
---@builds-field 1 V
---@return self<T & built>
function Query:WithField(name, fieldType) end

---@type Query<BagRow>
local query

local withTotal = query:WithField("total", "number")
-- withTotal has type Query<BagRow & {total: number}>
local item, total = withTotal:First("itemString", "total") -- string, number
```

Chained calls keep adding fields, and `query` itself keeps its original row type.
