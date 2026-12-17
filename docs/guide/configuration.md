# Configuration

wowlua-ls is configured with `.wowluarc.json` files in your project directories. None is needed to get started: the defaults work for most addons.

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

- **Anything that affects diagnostics is *isolated***: `ignore`, `diagnostics.*`, `globals.*`, `framexml`, `flavors`, `inference.*` and `plugins` come only from a file's nearest config. Keys that config doesn't set fall back to their **default**, *not* to a parent's value, so a check run from a subdirectory gives the same results as one run from the project root.
- **Editor-experience settings are *inherited***: `hint.*`, `codeLens.*`, `editor.*` and `completion.*` use the deepest config that sets the key, falling back to ancestors and then the default.
- **`library` is *inherited downward***: once any ancestor marks a subtree as a library, every file beneath it has diagnostics suppressed, and a nested config inside that subtree can't opt back in.

The [Configuration reference](/reference/configuration#hierarchy-behavior) has the policy for each setting.

::: warning Isolated settings do not inherit
A child config that only sets `diagnostics.enable` loses a parent's `flavors` and `framexml` unless it repeats them.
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

Use this for vendored libraries, generated code, or anything you don't want diagnostics on. Files starting with a shebang (`#!/usr/bin/lua`) are always skipped, with no `ignore` entry needed.

### `library`

Array of paths to scan for type information but with all diagnostics **suppressed**. Use this for third-party libraries you can't fix but whose types you still want available throughout your project.

```json
{ "library": ["Vendor/", "../shared-libs", "/opt/wow/shared"] }
```

Unlike `ignore`, which skips files entirely, `library` files are fully scanned, so their `@class`, `@alias`, global functions and other type information reach the rest of your workspace.

Relative entries use the same pattern syntax as `ignore`. An entry can also point outside the workspace, as an absolute path or a relative one like `../shared` (resolved from the config file's directory), so a library doesn't have to live inside your workspace.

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

Without it, a file listed in a flavor-specific `.toc` (e.g. `MyAddon_Vanilla.toc`) is still checked against that `.toc`'s flavors.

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

Some globals are allowed without being listed:

- `SavedVariables` and `SavedVariablesPerCharacter` from `.toc` files, in every file of the workspace, not only the addon that declares them: the game makes them ordinary globals, so an options addon can read its main addon's saved variables.
- `SLASH_*` slash command globals and `BINDING_HEADER_*` / `BINDING_NAME_*` key binding labels. Set `"allowSlashCommands": false` or `"allowBindingGlobals": false` inside `globals` to turn these off.
- Globals your code writes through `_G["PREFIX" .. key] = value` (or `_G[name .. "SUFFIX"]`): reads of any global with that prefix (or suffix) don't trigger `undefined-global`.
- Names bound in your `.xml` files: `mixin=` / `secureMixin=` table names and `<On… function="…">` script-handler function names.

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

Lua globals remain shared across addon roots. Only the addon namespace table is isolated. If addon roots are nested, the deepest one wins. Single-addon projects don't need it.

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

To suppress a diagnostic on one line or in one block of code rather than project-wide, use a `---@diagnostic` comment: see [Suppressing diagnostics](/guide/diagnostics#suppressing-diagnostics).

## Auto-reload

The server reloads a `.wowluarc.json` when it's saved, with no restart, in every editor. The same goes for `.toc` and `.xml` files, and for Lua files changed outside the editor, by a checkout for example. Folders added to the workspace while it's open are scanned too.

Plugins are the exception: they load when the server starts, so adding a `plugins` entry or editing a plugin file needs a restart.

## Mistakes in a config

`.wowluarc.json` is plain JSON, so comments and trailing commas aren't allowed. A config that fails to load, because of one of those or a setting with a value of the wrong type, is reported as an error on the file itself, at the mistake, and the editor shows a message about it. Until it's fixed, the settings it last loaded stay in effect, or, if it never loaded, its folder uses the config above it or the defaults. The message says which.

Settings that do nothing are warnings on the file: an unknown key, and a diagnostic code, severity or flavor that doesn't exist. A code a [plugin](/guide/plugins) reports is known once the plugin has loaded.

[`wowlua_ls check`](/guide/cli#check-lint-a-project) reports these too.
