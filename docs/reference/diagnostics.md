# All Diagnostics

Complete reference of every diagnostic code. For an introduction to how diagnostics work and how to configure them, see the [Diagnostics guide](/guide/diagnostics).

## Error severity

| Code | Description |
|---|---|
| `syntax` | Lua syntax error: code that doesn't parse |
| `safety-limit` | Analysis of the file hit an internal limit and stopped early, so some types and diagnostics may be missing. Reported at the top of the file, or, for an expression chain too long to analyze, where it starts (see [the guide](/guide/diagnostics#safety-limit)) |

## Warning severity

| Code | Description |
|---|---|
| `deprecated` | Call to a function marked `@deprecated` (flavor-aware: suppressed when the API is still live in a flavor the addon targets; see [Flavor Filtering](/guide/flavor-filtering#flavor-aware-deprecation)) |
| `discard-returns` | Ignoring `@nodiscard` return values |
| `type-mismatch` | Argument type vs `@param` mismatch (including [generic type arguments](/guide/generics#type-argument-checking), e.g. `Container<number>` vs `Container<boolean>`, and literal unions, e.g. `"x"` against `"A"\|"B"\|"C"` or `4` against `1\|2\|3`) |
| `return-mismatch` | Return type vs `@return` mismatch (including [generic type arguments](/guide/generics#type-argument-checking)) |
| `field-type-mismatch` | Field assignment vs `@field` type mismatch, or a key or value written into a table vs its `table<K, V>` or `T[]` type |
| `assign-type-mismatch` | Reassignment vs `@type` mismatch |
| `generic-constraint-mismatch` | Generic argument doesn't satisfy a class, alias, or `keyof` constraint |
| `param-constraint-mismatch` | Method called when the receiver's `@requires` type-param constraint isn't satisfied |
| `missing-parameter` | Missing required function arguments |
| `redundant-parameter` | Extra function arguments |
| `missing-return-value` | Return with fewer values than `@return` |
| `redundant-return-value` | Return with more values than `@return` |
| `grouped-return-mismatch` | Return values don't match any tuple-union `@return` case |
| `missing-return` | Function missing return statement |
| `undefined-global` | Reference to unresolved global name |
| `undefined-field` | Reading a nonexistent field on a `@class`, an intersection or table shape an annotation declares (`Frame & BackdropTemplate`, `{name: string}`), a module-private table (`local p = {}`), or a `string` value (`("x").foo`, checked against the `string` library) |
| `need-check-nil` | Field/method access on possibly-nil value **(off by default)** |
| `nil-index` | Bracket-indexing a table with a possibly-nil key **(off by default)** |
| `nil-table-key` | Table key type annotation includes nil (`table<string?, V>`) |
| `access-private` | Accessing `@field private` from outside |
| `access-protected` | Accessing `@field protected` from outside hierarchy (also `_`-prefixed fields when `implicitProtectedPrefix` is enabled) |
| `duplicate-index` | Duplicate keys in table constructors |
| `redundant-value` | Extra values in assignments |
| `unbalanced-assignments` | More variables than values in assignments, including when a function call returns fewer values than variables assigned |
| `missing-fields` | Missing required fields when constructing `@class` tables |
| `undefined-doc-class` | Undefined class name in `@class Foo: Parent` |
| `undefined-doc-name` | Undefined type name in annotations |
| `undefined-doc-param` | `@param` name not matching function parameters |
| `duplicate-doc-param` | Duplicate `@param` annotations |
| `duplicate-doc-field` | Duplicate `@field` annotations |
| `duplicate-doc-alias` | Duplicate `@alias` declarations |
| `doc-field-no-class` | `@field` on a non-`@class` table |
| `doc-func-no-function` | Function-level annotation (`@param`, `@return`, etc.) not attached to a function definition |
| `circle-doc-class` | Circular `@class` inheritance chains |
| `malformed-annotation` | Unknown or incomplete `---@` annotations |
| `builds-field-not-self` | `@builds-field` method uses `@return ClassName` instead of `@return self` |
| `unknown-diag-code` | Unknown code in `@diagnostic` directives |
| `unknown-cast-variable` | `@cast` of a variable that isn't in scope |
| `duplicate-constructor` | Multiple `@constructor` on a single class |
| `constructor-return` | `@constructor` with return other than `@return self` |
| `count-down-loop` | For-loop step direction doesn't match start/end |
| `wrong-flavor-api` | API not available in all declared flavors |
| `secret-arithmetic` | Arithmetic on a value that may be [secret](/guide/secrets) (retail) |
| `secret-comparison` | Comparing a value that may be [secret](/guide/secrets), including as a numeric `for` bound (retail) |
| `secret-condition` | Testing a boolean that may be [secret](/guide/secrets) in a condition or `and`/`or` (retail) |
| `secret-table-key` | Using a value that may be [secret](/guide/secrets) as a table key (retail) |
| `secret-argument` | Passing a value that may be [secret](/guide/secrets) to an API that rejects secrets from addon code (retail) |
| `secret-access` | Indexing (including a method call), calling, or taking the length of a value that may be [secret](/guide/secrets) (retail) |
| `redundant-class-generic` | Method redeclares class-level `@generic` |
| `cannot-call` | Calling a value whose type is not callable |
| `invalid-op` | Arithmetic, concatenation, or `<`/`>`/`<=`/`>=` applied to incompatible types (e.g. `+` on strings instead of `..`), or `#` on a value that has no length **(off by default)** |
| `create-global` | Implicit global creation |
| `invalid-class-parent` | Inheriting from a non-table type (`number`, `string`, literals, etc.) |
| `mixed-enum-values` | `@enum` with mixed number/string values or unsupported value types |
| `unknown-callback-event` | Event name passed to a callback registry that was never declared via `GenerateCallbackEvents` **(off by default)** |
| `class-shadows-builtin` | A workspace `@class` with its own `@field`s reuses a built-in WoW API class name |
| `redefined-local` | Same-scope local variable redefinition |
| `duplicate-set-field` | Overwriting a field on a `@class` table before anything reads its previous value |

## Hint severity

| Code | Description |
|---|---|
| `return-self-class-name` | Method uses `@return ClassName` instead of `@return self` |
| `unused-local` | Unreferenced local variables (an unused local function reports `unused-function` instead, which is off by default) |
| `unused-function` | Unused function definitions, including `local function f()` and `local f = function() end` **(off by default)** |
| `unused-vararg` | Function declares `...` but never uses it **(off by default)** |
| `shadowed-local` | Local variable shadows an outer-scope variable |
| `inject-field` | Setting undeclared fields on `@class` tables |
| `unreachable-code` | Code after return |
| `code-after-break` | Code after break |
| `incomplete-signature-doc` | Partial `@param`/`@return` annotations **(off by default)** |
| `missing-param-annotation` | Non-file-local function parameter has no `@param` **(off by default)** |
| `missing-return-annotation` | Non-file-local function returns a value but has no `@return` **(off by default)** |
| `empty-block` | Empty control flow body |
| `redundant-return` | Bare `return` at end of function |
| `trailing-space` | Line ends with whitespace |
| `not-precedence` | `not x <cmp> y` is `(not x) <cmp> y` |
| `redundant-or` | `or` where left side is always truthy (RHS is dead code) **(off by default)** |
| `redundant-and` | `and` where left side is always falsy (RHS is dead code) or always truthy (operator is a no-op) **(off by default)** |
| `redundant-condition` | `if`/`elseif`/`while` condition is [provably constant](#redundant-condition) **(off by default)** |
| `implicit-nil-return` | Bare `return` in function with optional `@return` **(off by default)** |
| `unknown-param-type` | Parameter has an unknown or `any` type **(off by default)** |
| `unknown-return-type` | Returned value has an unknown or `any` type **(off by default)** |
| `unknown-local-type` | Local, `for`, or global variable has an unknown or `any` type **(off by default)** |
| `unknown-field-type` | Class field has an unknown or `any` type **(off by default)** |

### `missing-param-annotation` / `missing-return-annotation`

Flag functions that lack `@param` / `@return` documentation. Enable them when you want every public function fully documented:

```json
{
  "diagnostics": {
    "enable": ["missing-param-annotation", "missing-return-annotation"]
  }
}
```

`missing-param-annotation` fires once per source parameter without a matching `@param` (the implicit `self` of a colon method and the conventional `_` throwaway are skipped, and so is a parameter that [takes its type from the method it overrides](/guide/classes#overriding-methods)). `missing-return-annotation` fires once on a function whose body returns a value but has no `@return`.

**Only functions reachable beyond their file are checked.** Checked:

- ✅ Global functions: `function GlobalFn() end`
- ✅ Methods/fields on a global table: `function GlobalApi.Run() end`
- ✅ Methods/fields on a `@class`: `function Widget:SetValue() end`
- ✅ Methods/fields on the addon namespace: `function ns.Module.Process() end`
- ✅ Methods on a local table that is attached to the addon namespace (`local M = {}; function M.foo() end; ns.M = M`)

Skipped:

- ❌ `local function` definitions
- ❌ Anonymous function literals (`local f = function() … end`, callback arguments)
- ❌ Bare `function foo()` that reassigns a forward-declared `local foo`
- ❌ **Methods on a file-private local table** (`local cache = {}; function cache.get() end`) that never escapes the file

This differs from `incomplete-signature-doc`, which fires only when a signature is *partially* annotated (and regardless of where the function lives). `missing-*-annotation` fires even on a completely undocumented function, but only for non-file-local ones. With both enabled, a partially-annotated global reports under both.

### `redundant-condition`

Flags `if`/`elseif`/`while`/`repeat...until` conditions that are provably always true or always false. Detected patterns:

- **Always-truthy/falsy type**: the condition's resolved type is guaranteed truthy (e.g. `table`, `number`) or guaranteed falsy (`nil`).
- **Negation of a constant**: `not expr` where `expr` is itself always truthy or always falsy (e.g. `if not tbl` where `tbl` is a table).
- **Type-incompatible equality**: `==`/`~=` between values whose types can never match at runtime (e.g. `num == "hello"`, `nonNilVar == nil`).
- **Literal-union miss**: `x == "c"` where `x` is typed as `"a"|"b"` and `"c"` is not a member.
- **Two-literal comparison**: both sides are concrete literals (e.g. `1 == 2`, `"a" == "a"`, `3 < 2`).
- **Self-comparison**: `x < x` or `x > x` (always false). `<=`/`>=`/`==`/`~=` self-comparisons are left alone, since NaN breaks them.
- **Redundant `type()` guard**: `type(x) == "number"` where `x` is already known to be a `number` (always true) or can never be a `number` (always false).

Loop idioms (`while true`, `repeat...until false`) are not flagged, and neither are conditions referencing variables reassigned inside loops.

### `unused-function`

Flags function definitions that are never referenced anywhere in the workspace. Covers top-level global functions, methods defined on tables (e.g. `function NS.Method()`), and `local` functions (an unused `local function f()` reports `unused-function`, not `unused-local`).

**What counts as "used":**

- Called anywhere in the workspace, including `self:Method()` calls
- Referenced as a value (e.g. passed as a callback, stored in a variable or table)
- Named by a string where the API takes a method name, such as `self:ScheduleTimer("OnTick", 1)` (parameters typed `keyof T`)
- Used in XML: a script handler's `function="..."` or `method="..."`, a `<KeyValue type="global">`, or the script inside a handler or a `Bindings.xml` binding. XML doesn't say which table a method is on, so every method with the name counts as used.
- Named by an `## AddonCompartmentFunc:` header (or its `OnEnter`/`OnLeave` variants) in a `.toc` file

**What is skipped (not flagged):**

- Callbacks and overrides: methods that a class the table inherits from declares. This covers `OnInitialize`, `OnEnable`, `OnDisable` and `OnModuleCreated` on Ace3 addons and modules, and overrides of built-in methods such as `SetPoint`. To exempt the callbacks of your own framework, declare them on its base class: `---@field OnRefresh? fun(self)`.
- Methods named after a game event or one declared with `@event`, such as `function frame:PLAYER_LOGIN()`, which event frames call with `self[event](self, ...)`
- Functions whose name starts with `_` (convention for intentionally unused)
- Functions defined in library files (directories marked with `library` in `.wowluarc.json`)
- Interface methods: if 2+ distinct tables define a method taking `self` (`function T:Method()` or `function T.Method(self)`) with the same name, those methods are treated as callbacks a framework calls. This also covers a method and its override in a subclass. Static functions such as `function Module.Reset()` are always checked and don't count toward the 2.

## TOC file diagnostics

These diagnostics apply to `.toc` files only. See the [TOC Files guide](/guide/toc-files) for details.

| Code | Severity | Description |
|---|---|---|
| `toc-missing-interface` | Warning | Required `## Interface:` field is missing |
| `toc-duplicate-header` | Warning | Same header key appears more than once, except list headers a repeat appends to (`SavedVariables`, `SavedVariablesPerCharacter`, `Dependencies`, `LoadWith`, `LoadManagers`, `AllowLoadGameType`, `ExcludeLoadGameType`) |
| `toc-unknown-header` | Hint | Header not in the known catalog and not an `X-*` custom field |
| `toc-invalid-interface` | Error | Interface value is not a valid numeric version |
| `toc-nonexistent-file` | Warning | Referenced file does not exist on disk |
| `toc-invalid-value` | Warning | Unknown game type in `AllowLoadGameType` / `ExcludeLoadGameType` (header or per-line), or a header missing its colon |

## LuaLS compatibility aliases

| Alias | Maps to |
|---|---|
| `invisible` | `access-private`, `access-protected` |
| `param-type-mismatch` | `type-mismatch` |
| `return-type-mismatch` | `return-mismatch` |

LuaLS codes with no equivalent here (e.g. `lowercase-global`, `cast-type-mismatch`,
`unused-label`) are accepted in `---@diagnostic` directives without an
`unknown-diag-code` warning. They suppress nothing.
