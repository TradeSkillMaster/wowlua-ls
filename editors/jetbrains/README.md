# WoW Lua Language Server - JetBrains Plugin

IntelliJ-based plugin that connects any JetBrains IDE (IntelliJ IDEA, PyCharm, WebStorm, GoLand, etc.) to the [wowlua_ls](https://github.com/TradeSkillMaster/wowlua-ls) language server via LSP.

## Features

All features are provided by the `wowlua_ls` language server:

- 9,000+ WoW API stubs built in (retail, classic, classic era, WoW Forever)
- Event handler typing with per-event payload params
- XML frame scanning for frame definitions, virtual templates, and mixins
- TOC file support - hover, completions, go-to-definition, and diagnostics
- Metatable inference, correlated narrowing, mixin and template support
- Flavor filtering - warns on APIs unavailable in your target game version
- Secret values (retail 12.x) - flags comparisons, arithmetic, and other operations that error on secret API results
- 80+ diagnostics for type safety, nil checking, annotation correctness, and WoW-specific checks
- Diagnostic plugins for project-specific conventions
- Powerful generics, builder patterns, signature help with overload resolution
- Code completion, go-to-definition, find references, rename, semantic tokens

The plugin adds:

- Lua and TOC syntax highlighting via the shared TextMate grammar (same grammar as the VS Code extension)
- LSP client wiring via [LSP4IJ](#lsp-backend)

## Installation

Install **WoW Lua Language Server** from the [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/31581-wow-lua-language-server), or from **Settings → Plugins → Marketplace** (search for "WoW Lua"). It works in any JetBrains IDE 2025.2 or newer.

The Marketplace pulls in [LSP4IJ](https://plugins.jetbrains.com/plugin/23257-lsp4ij), a required dependency, and the plugin bundles the `wowlua_ls` server for:

- Windows on x64 (Windows 11 on Arm runs it through its built-in emulation)
- macOS on Intel and Apple silicon
- Linux on x64 and arm64, for glibc-based distributions

On those platforms there's nothing else to install: open a `.lua` or `.toc` file of your addon and the server starts.

### Using your own server binary

On any other platform (another CPU architecture, FreeBSD, or a musl-based Linux such as Alpine), [build the server](#building-from-source) on that machine, then set **Settings → Languages & Frameworks → WoW Lua LS → Server path** to the binary's absolute path, or put its directory on your PATH. Applying the setting restarts the server. The same setting runs a server you built yourself in place of the bundled one.

The plugin runs, in order: the server path from that setting, the binary bundled for this platform, then `wowlua_ls` on PATH. The setting is IDE-wide and machine-local (it doesn't sync through Backup and Sync), so no project can choose the program it runs. When none of them can run, the "Cannot start server" notification says why.

## LSP backend

The plugin drives the language server through Red Hat's [LSP4IJ](https://plugins.jetbrains.com/plugin/23257-lsp4ij) client on every IDE. LSP4IJ works across all JetBrains IDEs (including Community-based ones), serves files outside the project content (e.g. go-to-definition targets inside WoW API stubs), and scopes servers strictly per project. You can turn the server off without uninstalling the plugin from LSP4IJ's **Languages & Frameworks → Language Servers** settings.

## Notes

- The plugin does not register a `.lua` file type or language of its own — syntax coloring comes from TextMate bundles, and all analysis comes from the LSP server. It coexists with other Lua plugins at the file-type level, though running two language servers on the same files is not recommended.
- Code folding and structure view come from the LSP server, not from an IDE-side parser.

## Building from source

Building the plugin needs JDK 21+. A plugin you build yourself bundles no server, so it runs the one set in **Server path** or found on PATH (see [Using your own server binary](#using-your-own-server-binary)).

### 1. Build the `wowlua_ls` binary

Building needs [Git LFS](https://git-lfs.com), which stores the WoW API stubs; install it before you clone:

```bash
git clone https://github.com/TradeSkillMaster/wowlua-ls.git
cd wowlua-ls
cargo build --release
```

If you cloned without Git LFS, the build stops and says so: run `git lfs install` and `git lfs pull` in the checkout, then build again.

Then set **Settings → Languages & Frameworks → WoW Lua LS → Server path** to the absolute path of `target/release/wowlua_ls`, or put `target/release` on your PATH.

### 2. Build the plugin

```bash
cd editors/jetbrains
./gradlew buildPlugin
```

The plugin ZIP will be at `build/distributions/wowlua-ls-0.0.1.zip`.

### 3. Install

1. Open your JetBrains IDE
2. Go to **Settings → Plugins → ⚙️ → Install Plugin from Disk...**
3. Select the ZIP file from step 2

## Development

To run the plugin in a sandbox IDE for development:

```bash
./gradlew runIde
```

This launches a fresh IntelliJ instance with the plugin loaded. Open any directory containing `.lua` files to test.

## Project structure

```
src/main/
├── kotlin/com/tradeskillmaster/wowluals/
│   ├── lsp4ij/
│   │   ├── WowLuaLanguageServerFactory.kt      # LSP4IJ client wiring (server + enablement)
│   │   ├── WowLuaLanguageServerApi.kt          # The server's requests beyond LSP (wowlua/typeHover)
│   │   ├── WowLuaGotoDeclarationHandler.kt     # Keeps the caret in place when a symbol has no definition
│   │   ├── WowLuaMultiDefinitionGotoHandler.kt # Picker on every go-to-definition with several targets
│   │   ├── WowLuaHoverFeature.kt               # Makes the types in a hover's signature clickable
│   │   ├── HoverTypeLinks.kt                   # Finds those type names (mirrors the server's scanner)
│   │   ├── WowLuaTypeLinkHandler.kt            # Resolves a click on a hover type link
│   │   ├── MultiCaretCompletion.kt             # Repeats an accepted completion at the other carets
│   │   └── WowLuaTypeDocumentationTarget.kt    # The clicked type's own hover
│   ├── WowLuaServerPath.kt                     # wowlua_ls binary resolution (setting, bundled, PATH)
│   ├── WowLuaServerPathSettings.kt             # The user's own server path (application-level, not synced)
│   ├── WowLuaSettingsConfigurable.kt           # Settings → Languages & Frameworks → WoW Lua LS
│   ├── WowLuaStubDir.kt                        # On-disk stub directory for go-to-definition into WoW API stubs
│   ├── WowLuaTextMateBundleProvider.kt         # Registers the bundled TextMate grammars
│   └── WowLuaSettings.kt                       # Persistent settings (LSP4IJ server enable/disable)
└── resources/META-INF/
    ├── plugin.xml                              # Plugin descriptor (LSP4IJ server registration)
    └── textmate.xml                            # TextMate bundle registration
```
