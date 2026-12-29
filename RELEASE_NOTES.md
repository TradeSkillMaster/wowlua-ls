**New**
- A function assigned to a field, variable or return value declared as a function takes its parameter types from that declaration. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/basic-annotations.html#functions-assigned-to-a-typed-field))
- `@param ... string` now types the values read from `...`. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/basic-annotations.html#variadic-parameters))
- `field-type-mismatch` now flags keys and values that don't fit a declared `table<K, V>` or `T[]`. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/diagnostics.html#field-type-mismatch))
- `field-type-mismatch` now checks fields written on an object returned by a function call. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/diagnostics.html#field-type-mismatch))
- `---@type` now works on a later assignment to a variable. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/basic-annotations.html))
- A `@generic` can be inferred from a class's type argument, as in `@param tbl Table<U>`. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/generics.html#inferring-from-a-type-argument))
- `built` can be used inside other types in `@return`, such as `Table<built>` or `built[]`. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/builder-pattern.html#containers-of-the-built-type))
- Type guards such as `frame:IsObjectType("Button")` now narrow the rest of the condition they're in. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/type-guards.html#within-one-condition))

**Bug Fixes**
- `unused-function` no longer flags functions used from XML or a `.toc` file, methods named after events, or library callbacks such as `OnInitialize`.
- Generic classes such as `Query<Row>` keep their type arguments when copied to a local, read from another file, or stored in lists, maps and callbacks.
- Built types now resolve the same in every file, including for chains written inside a function or callback.
- `select` and `pcall` now give the types returned by the specific call they wrap.
- Setting an optional function field no longer makes it non-optional.
- Setting a field that a parent class declares no longer replaces its declared type.
- A type guard no longer turns a more specific class into the one it checks for.
- `T[K]` is now `any` when nothing says what `T` is.

**Improvements**
- The Windows binaries are now signed. (#78)
