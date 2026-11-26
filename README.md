# wowlua-ls

[![VS Code Marketplace](https://img.shields.io/visual-studio-marketplace/v/TradeSkillMaster.wowlua-ls?label=VS%20Code%20Marketplace)](https://marketplace.visualstudio.com/items?itemName=TradeSkillMaster.wowlua-ls)
[![Open VSX](https://img.shields.io/open-vsx/v/TradeSkillMaster/wowlua-ls?label=Open%20VSX)](https://open-vsx.org/extension/TradeSkillMaster/wowlua-ls)

A language server for World of Warcraft addon development. Built specifically for WoW Lua, not a general-purpose Lua LS with WoW bolted on.

> [!NOTE]
> **wowlua-ls is in beta.** It's under active development and improving fast. If you run into issues, have feature requests, or want to contribute, join us on [Discord](https://discord.gg/XgqevqEqJK). Your feedback directly shapes the project.

## Why wowlua-ls

LuaLS is an excellent general-purpose Lua language server. But WoW addons aren't general-purpose Lua: the API is enormous, and the patterns every addon is built from (event handlers, mixins, XML-defined frames, multi-flavor code) are exactly the ones generic tooling can't see. wowlua-ls is built for them.

|  | LuaLS | wowlua-ls |
|---|---|---|
| WoW API (retail · classic · classic era · Forever) | Install a third-party stub addon | **9,000+ stubs built in**, zero setup |
| Event handler payloads | Untyped `...` | **1,000+ events** with fully typed `...` |
| XML frames & templates | Invisible to the language server | Scanned into typed classes and globals |
| `.toc` files | Unsupported | Hover, completion, go-to-def, diagnostics |
| Wrong-flavor API calls | Not detected | Flagged with `wrong-flavor-api` |
| Secret values (retail 12.x) | Not detected | Comparisons, arithmetic, table keys, indexing, and API arguments flagged |
| Mixins & templates | Annotate by hand | `CreateFrame` / `Mixin` infer `A & B` automatically |

And it goes well beyond stubs. The type engine understands the patterns addons are actually written in:

- **Metatable inference**: understands `setmetatable` + `__index`, chained metatables, `__call`, operator metamethods. Your OOP patterns just work without annotations.
- **Correlated narrowing**: check one return value, and the LS narrows the rest. Eliminates false positives from multi-return functions. Works automatically - no annotations needed in most cases.
- **Powerful generics**: parameterized classes, constrained type parameters, backtick factory annotations, function-type projections (`params<F>`, `returns<F>`). Class-level generics propagate through method calls automatically.
- **Builder pattern**: `@builds-field` tracks progressive type construction across chained method calls.
- **80+ diagnostics**: type safety, nil checking, annotation correctness, code quality, and WoW-specific checks. Each one individually configurable per-line or per-project.
- **Diagnostic plugins**: write custom Lua scripts to enforce project-specific conventions. Query local variables, field accesses, and method calls to emit your own diagnostics.
- **CI-ready CLI**: `wowlua_ls check path/to/addon` lints your addon and exits non-zero on diagnostics. Drop it into your CI pipeline.

Full feature list and a complete LuaLS comparison in the [documentation](https://tradeskillmaster.github.io/wowlua-ls/guide/why-wowlua-ls).

## Install

Switching from LuaLS? Turn it off for your addon so hovers, completions and diagnostics aren't doubled, and move your `.luarc.json` settings to `.wowluarc.json`: see [Coming from LuaLS](https://tradeskillmaster.github.io/wowlua-ls/guide/coming-from-luals).

### VS Code

Install **wowlua-ls** from the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=TradeSkillMaster.wowlua-ls). The extension bundles the language server binary for Windows, macOS and Linux (x64 and Arm) - no separate install needed. On other platforms, build the server and set `wowlua-ls.server.path` in your User settings ([details](https://tradeskillmaster.github.io/wowlua-ls/guide/getting-started#platforms-without-a-bundled-server)).

On editors that use the [Open VSX Registry](https://open-vsx.org/extension/TradeSkillMaster/wowlua-ls) instead of the Marketplace (VSCodium, Cursor, Gitpod, Eclipse Theia), install it from there - it's the same extension.

### JetBrains IDEs

Install **WoW Lua Language Server** from the [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/31581-wow-lua-language-server) (or **Settings → Plugins → Marketplace**, search for "WoW Lua"). Works in any JetBrains IDE 2025.2 or newer; it uses the [LSP4IJ](https://plugins.jetbrains.com/plugin/23257-lsp4ij) plugin as its LSP client, which the Marketplace installs automatically as a dependency. The plugin bundles the language server binary for Windows, macOS and Linux (x64 and Arm) - no separate install needed. On other platforms, build the server and set it under **Settings → Languages & Frameworks → WoW Lua LS** ([details](https://tradeskillmaster.github.io/wowlua-ls/guide/getting-started#platforms-without-a-bundled-server)).

### Zed

The extension isn't in Zed's extension registry yet; install it as a dev extension. With Rust installed through [rustup](https://rustup.rs), clone [wowlua-ls-zed](https://github.com/TradeSkillMaster/wowlua-ls-zed), run `zed: install dev extension` in Zed, and pick the clone. The extension downloads the language server binary on first use - no separate install needed.

Zed gets its languages from extensions, so install the **Lua** extension too (Zed offers it the first time you open a `.lua` file), plus **wow-toc** if you want `.toc` files analyzed. See the [extension README](https://github.com/TradeSkillMaster/wowlua-ls-zed#readme) for settings, including how to disable LuaLS on Lua buffers so diagnostics aren't reported twice.

### Neovim

Neovim has built-in LSP support - no plugin required. Get the binary (download from [GitHub Releases](https://github.com/TradeSkillMaster/wowlua-ls/releases) or [build it from source](#other-editors)), then add to your config:

```lua
vim.filetype.add({ extension = { toc = 'toc' } })

vim.lsp.config('wowlua_ls', {
  cmd = { '/path/to/wowlua_ls' },
  filetypes = { 'lua', 'toc' },
  root_dir = function(bufnr, on_dir)
    on_dir(vim.fs.root(bufnr, '.wowluarc.json')
      or vim.fs.root(bufnr, function(name) return name:match('%.toc$') ~= nil end)
      or vim.fs.root(bufnr, '.git'))
  end,
  workspace_required = false,
})
vim.lsp.enable('wowlua_ls')
```

See the [Getting Started guide](https://tradeskillmaster.github.io/wowlua-ls/guide/getting-started) for LazyVim and nvim-lspconfig setup.

### Other editors

Building from source needs [Git LFS](https://git-lfs.com), which stores the WoW API stubs; install it before you clone:

```bash
git clone https://github.com/TradeSkillMaster/wowlua-ls.git
cd wowlua-ls
cargo build --release
```

If you cloned without Git LFS, the build stops and says so: run `git lfs install` and `git lfs pull` in the checkout, then build again. `cargo install --git` and source archives don't fetch LFS files, so build from a clone.

The binary is at `target/release/wowlua_ls`. Run it as an LSP server over stdio for Lua files.

## Quick start

Open a WoW addon folder. wowlua-ls automatically scans `.lua` files, loads WoW API stubs, and starts reporting diagnostics. No configuration required.

For project-specific settings, add a `.wowluarc.json`:

```json
{
  "ignore": ["Libs/"],
  "flavors": ["retail", "classic"],
  "diagnostics": {
    "enable": ["need-check-nil"]
  }
}
```

See the [Configuration guide](https://tradeskillmaster.github.io/wowlua-ls/guide/configuration) for all options.

## Features

Beyond the WoW-specific intelligence above, wowlua-ls is a complete language server:

### IDE features

Hover (with clickable types), go-to-definition (lists every site when a global or type is defined across multiple files), find references, rename, completions, signature help, semantic tokens, inlay hints (6 categories), code lens (usages, implementations, overrides), and call hierarchy.

### Type system

The LuaLS annotation syntax (`@param`, `@return`, `@class`, `@field`, `@generic`, `@overload`, etc.) plus WoW-specific extensions (`@event`, `@defclass`, `@builds-field`, `@type-narrows`, `@flavor-narrows`, and more). Full type system with unions, intersections, generics, parameterized classes, anonymous table shapes, optionals, lateinit, tuple-union returns, and opaque aliases.

See the [annotation reference](https://tradeskillmaster.github.io/wowlua-ls/reference/annotations) and [diagnostic reference](https://tradeskillmaster.github.io/wowlua-ls/reference/diagnostics).

## CLI

Lint an addon from the command line:

```bash
wowlua_ls check path/to/addon
wowlua_ls check path/to/addon --severity hint
```

Exit code is `1` if any diagnostics are found - suitable for CI.

Generate Markdown API documentation for your addon's classes (one page per `@class`, ready to embed in a VitePress site):

```bash
wowlua_ls doc path/to/addon --out-dir docs/api
```

See the [CLI guide](https://tradeskillmaster.github.io/wowlua-ls/guide/cli) for details.

## Documentation

Full documentation at **[tradeskillmaster.github.io/wowlua-ls](https://tradeskillmaster.github.io/wowlua-ls/)**

- [Getting Started](https://tradeskillmaster.github.io/wowlua-ls/guide/getting-started)
- [Annotation Guide](https://tradeskillmaster.github.io/wowlua-ls/guide/basic-annotations)
- [Configuration Reference](https://tradeskillmaster.github.io/wowlua-ls/reference/configuration)
- [Diagnostic Plugins](https://tradeskillmaster.github.io/wowlua-ls/guide/plugins)
- [Contributing](https://tradeskillmaster.github.io/wowlua-ls/guide/development)
- [Discord](https://discord.gg/XgqevqEqJK)

## License

GPL-3.0
