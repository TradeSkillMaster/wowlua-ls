# Configuration

wowlua-ls is configured via `.wowluarc.json` files placed in your project directories. No configuration is required to get started. The defaults work for most addons.

wowlua-ls doesn't read LuaLS's `.luarc.json`. [Coming from LuaLS](/guide/coming-from-luals#settings) shows where its common settings go.

## File placement

Config files are hierarchical, like `.gitignore`. Place one at your workspace root for project-wide settings:

```
MyAddon/
├── .wowluarc.json         ← project-wide config
├── Core/
│   └── Core.lua
├── Libs/
│   ├── .wowluarc.json     ← directory override (e.g., ignore everything)
│   └── LibStub/
└── Tests/
    ├── .wowluarc.json     ← enable strict diagnostics for tests
    └── TestSuite.lua
```

How settings combine depends on whether they affect diagnostics:

- **Anything that affects diagnostics is *isolated***: a file's effective value comes solely from its single nearest ancestor config. Keys that config doesn't set fall back to their **default**, *not* to a parent's value. This covers `ignore`, `diagnostics.*`, `globals.*`, `framexml`, `flavors`, `inference.*`, and `plugins`. The point is that a check run from a subdirectory produces the same results as one run from the project root.
- **Editor-experience settings are *inherited***: `hint.*`, `codeLens.*`, `editor.*`, and `completion.*` use the deepest config that sets the key, falling back to ancestors and then the default.
- **`library` is *inherited downward***: once any ancestor marks a subtree as a library, every file beneath it has diagnostics suppressed, and a nested config inside that subtree cannot opt back in.

`ignore` and `library` patterns are always relative to the config file's directory. For the full per-setting policy table, see the [Configuration reference](/reference/configuration#hierarchy-behavior).

::: warning Isolated settings do not inherit
If a subdirectory has its own `.wowluarc.json`, any isolated setting it does **not** restate reverts to the default. It does *not* pick up the parent's value. A child config that only sets `diagnostics.enable` will lose a parent's `flavors` and `framexml` unless it repeats them.
:::

## Settings

An example using the most common settings. For every key with its type and default, including `codeLens`, `editor`, and `completion`, see the [Configuration reference](/reference/configuration).

```json
{
  "addonRoot": false,
  "ignore": ["Libs/", "External/"],
  "library": ["Vendor/", "../shared-libs"],
  "flavors": ["retail", "classic"],
  "globals": {
    "read": ["LibStub", "AceDB"],
    "write": ["MyAddonDB"]
  },
  "hint": {
    "enable": true,
    "parameterNames": true,
    "variableTypes": true,
    "functionReturnTypes": false,
    "forVariableTypes": true,
    "parameterTypes": false,
    "chainedReturnTypes": false
  },
  "inference": {
    "backwardParamTypes": true,
    "correlatedReturnOverloads": true,
    "implicitProtectedPrefix": false
  },
  "plugins": [".wowlua-ls/my-check.lua"],
  "diagnostics": {
    "disable": ["inject-field"],
    "enable": ["need-check-nil", "unused-function"],
    "severity": {
      "unused-local": "warning",
      "unused-function": "warning"
    }
  }
}
```

### `plugins`

Array of paths to Lua diagnostic plugin scripts. Paths are relative to the config file's directory. See the [Diagnostic Plugins](/guide/plugins) guide for the full API.

```json
{ "plugins": [".wowlua-ls/my-check.lua"] }
```

### `ignore`

Array of path prefixes to exclude from scanning. Relative to the config file's directory. Patterns ending with `/` match directory prefixes.

```json
{ "ignore": ["Libs/", "External/", "scratch.lua"] }
```

Use this for vendored libraries, generated code, or anything you don't want diagnostics on.

Files starting with a shebang (`#!/usr/bin/lua`) are always skipped automatically - no `ignore` entry needed.

### `library`

Array of paths to scan for type information but with all diagnostics **suppressed**. Use this for third-party libraries you can't fix but whose types you still want available throughout your project.

```json
{ "library": ["Vendor/", "../shared-libs", "/opt/wow/shared"] }
```

This differs from `ignore` in an important way:

- **`ignore`** skips the files entirely: no scanning, no types, no diagnostics.
- **`library`** fully scans and analyzes the files (their `@class`, `@alias`, global functions, and other type information flow to the rest of your workspace) but no diagnostics are reported on the library files themselves.

Relative entries use the same pattern syntax as `ignore`. Absolute paths are supported, as are relative paths that point *outside* the workspace (e.g. `../shared`). These are resolved against the config file's directory and scanned as extra external directories, so a library doesn't have to live inside your workspace. Prefer a relative `../` path over an absolute one for libraries checked into version control, since it stays portable across machines.

Marking a directory as a library suppresses diagnostics for the **whole subtree**. Unlike the isolated diagnostics settings, this is inherited downward: a vendored library that ships its own `.wowluarc.json` cannot re-enable diagnostics for itself. The ancestor's `library` declaration wins. See the [reference](/reference/configuration#library) for the full hierarchy semantics.

### `framexml`

Whether FrameXML API globals are available. Default: `true`.

```json
{ "framexml": false }
```

Set to `false` to treat FrameXML-specific globals (e.g. `SetUIPanelAttribute`) as undefined. Useful for library code that shouldn't depend on FrameXML.

### `flavors`

Array of WoW flavor names the project targets. Enables the `wrong-flavor-api` diagnostic. See [Flavor Filtering](/guide/flavor-filtering).

```json
{ "flavors": ["retail", "classic"] }
```

When omitted or empty, there is no project-wide flavor list, but a file listed in a flavor-specific `.toc` (e.g. `MyAddon_Vanilla.toc`) is still checked against that `.toc`'s flavors.

### `globals`

Declare external globals that shouldn't trigger diagnostics:

```json
{
  "globals": {
    "read": ["LibStub", "AceDB", "AceLocale"],
    "write": ["MyAddonDB"]
  }
}
```

- **`read`**: global names that may be accessed without `undefined-global`
- **`write`**: global names that may be created/assigned without `create-global` (and read without `undefined-global`)

Use `read` for globals provided by other addons or libraries not in stubs. Use `write` for globals your addon intentionally exports.

Globals matching `SLASH_*` (slash command definitions like `SLASH_MYADDON1 = "/myaddon"`) are automatically allowed by default. Set `"allowSlashCommands": false` inside `globals` to disable this.

Globals matching `BINDING_HEADER_*` and `BINDING_NAME_*` (keybinding label definitions like `BINDING_HEADER_MYADDON = "MyAddon"`) are also automatically allowed. Set `"allowBindingGlobals": false` inside `globals` to disable this.

Dynamic global prefixes are also detected automatically. When a file writes globals through a pattern like `_G["PREFIX" .. key] = value` (or `_G[name .. "SUFFIX"]`), the language server registers a wildcard entry (`PREFIX*` or `*SUFFIX`) so that reads of those globals in other files don't trigger `undefined-global`. This is common in localization code that exports translation strings (e.g. `_G["MYADDON_L_" .. key] = value`).

Names bound in your `.xml` files are allowed too: `mixin=` / `secureMixin=` table names and `<On… function="…">` script-handler function names.

`SavedVariables` and `SavedVariablesPerCharacter` from `.toc` files are automatically added to both lists - you don't need to configure them manually. They're allowed in every file of the workspace, not only the addon that declares them, since the game makes them ordinary globals: an options addon can read and reset its main addon's saved variables.

### `inference`

Control the LS's type inference behavior:

| Setting | Default | Description |
|---|---|---|
| `backwardParamTypes` | `true` | Infer parameter types from body usage (arithmetic, concatenation, typed-function args) |
| `correlatedReturnOverloads` | `true` | Infer correlated return patterns for sibling narrowing |
| `implicitProtectedPrefix` | `false` | Treat `_`-prefixed data fields as implicitly `protected` |

```json
{
  "inference": {
    "backwardParamTypes": false
  }
}
```

Set `backwardParamTypes` to `false` in strict-typing projects where you want unannotated parameters to stay visible as unknown types.

Set `correlatedReturnOverloads` to `false` if the inferred narrowing suppresses `need-check-nil` warnings you actually want.

Set `implicitProtectedPrefix` to `true` if your project follows the `_`-prefix convention for internal fields and you want `access-protected` diagnostics on external access. See [Implicit protected for `_` prefixes](/guide/classes#implicit-protected-for-prefixes).

### `hint`

Configure inlay hints, inline annotations the editor shows next to your code. Hints are **enabled by default**.

| Setting | Default | Description |
|---|---|---|
| `enable` | `true` | Master switch: set to `false` to disable all hints |
| `parameterNames` | `true` | Parameter names at call sites |
| `variableTypes` | `true` | Inferred types on `local` declarations |
| `functionReturnTypes` | `false` | Inferred return types on function definitions |
| `forVariableTypes` | `true` | Inferred types on `for ... in` loop variables |
| `parameterTypes` | `false` | Inferred types on function parameters |
| `chainedReturnTypes` | `false` | Intermediate return types in method chains |

By default you get parameter names, variable types, and for-loop types. Return type, parameter type, and chained return type hints are off by default because they can be noisy on large codebases.

To enable everything:

```json
{
  "hint": {
    "functionReturnTypes": true,
    "parameterTypes": true,
    "chainedReturnTypes": true
  }
}
```

To disable hints entirely:

```json
{
  "hint": {
    "enable": false
  }
}
```

### `diagnostics`

Fine-grained control over which diagnostics fire and at what severity:

```json
{
  "diagnostics": {
    "disable": ["inject-field"],
    "enable": ["need-check-nil", "implicit-nil-return", "unused-function"],
    "severity": {
      "unused-local": "warning",
      "unused-function": "warning"
    }
  }
}
```

- **`disable`**: suppress these diagnostic codes
- **`enable`**: opt into diagnostics that are off by default, or counteract a `disable` entry in the same config
- **`severity`**: override severity: `"error"`, `"warning"`, `"information"` (or `"info"`), `"hint"`

#### Diagnostics disabled by default

These diagnostics are off unless you explicitly enable them:

`need-check-nil`, `nil-index`, `implicit-nil-return`, `invalid-op`, `unused-vararg`, `unused-function`, `incomplete-signature-doc`, `missing-param-annotation`, `missing-return-annotation`, `redundant-or`, `redundant-and`, `redundant-condition`, `unknown-callback-event`, `unknown-param-type`, `unknown-return-type`, `unknown-local-type`, `unknown-field-type`

### `addonRoot`

Marks this directory as a separate addon root for namespace isolation. Default: `false`.

When your workspace contains multiple addons side by side, the addon namespace (`local _, ns = ...`) is shared across all files by default. Setting `addonRoot: true` in each addon's `.wowluarc.json` isolates their namespace tables so fields defined in one addon aren't visible in another.

```
workspace/
├── AddonA/
│   ├── .wowluarc.json     ← { "addonRoot": true }
│   ├── Core.lua
│   └── Libs/
│       └── LibStub/        ← no addonRoot - part of AddonA
└── AddonB/
    ├── .wowluarc.json     ← { "addonRoot": true }
    └── Main.lua
```

```json
{ "addonRoot": true }
```

Lua globals remain shared across addon roots. Only the addon namespace table is isolated. If addon roots are nested, the deepest one wins.

Not needed for single-addon projects (the default behavior is unchanged).

### Recommended starting config

For a typical WoW addon:

```json
{
  "ignore": ["Libs/"],
  "diagnostics": {
    "enable": ["need-check-nil"]
  }
}
```

For a multi-flavor addon:

```json
{
  "ignore": ["Libs/"],
  "flavors": ["retail", "classic"],
  "diagnostics": {
    "enable": ["need-check-nil"]
  }
}
```

For strict typing:

```json
{
  "ignore": ["Libs/"],
  "diagnostics": {
    "enable": [
      "need-check-nil",
      "unknown-param-type",
      "unknown-return-type",
      "unknown-local-type"
    ]
  }
}
```

## Inline suppression

Any diagnostic can be suppressed on a per-line basis with `@diagnostic`:

```lua
---@diagnostic disable-next-line: unused-local
local unused = computeSomething()
```

Or for a block:

```lua
---@diagnostic disable: create-global
MY_GLOBAL = true
OTHER_GLOBAL = false
---@diagnostic enable: create-global
```

## Auto-reload

The server reloads a `.wowluarc.json` when it's saved, with no restart, in every editor. The same goes for `.toc` and `.xml` files, and for Lua files changed outside the editor, by a checkout for example. The editor reports those changes to the server where it can; where it can't, as in Neovim on Linux, the server watches the workspace itself. Folders added to the workspace while it's open are scanned too.

Plugins are the exception everywhere: they load when the server starts, so adding a `plugins` entry or editing a plugin file needs a restart.

## Mistakes in a config

`.wowluarc.json` is plain JSON, so comments and trailing commas aren't allowed. A config that fails to load, because of one of those or a setting with a value of the wrong type, is reported as an error on the file itself, at the mistake, and the editor shows a message about it. None of its settings apply until it's fixed. If it loaded before, the settings it last loaded stay in effect; otherwise its folder uses the config above it, or the defaults. The message says which.

Settings that do nothing are warnings on the file: an unknown key, and a diagnostic code, severity or flavor that doesn't exist. A code a [plugin](/guide/plugins) reports is known once the plugin has loaded.

[`wowlua_ls check`](/guide/cli#check-lint-a-project) reports these too.
