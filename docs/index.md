---
layout: home

hero:
  name: wowlua-ls
  text: The language server built for WoW addons
  tagline: "WoW-native intelligence that general-purpose Lua tooling can't match: 9,000+ WoW API stubs, typed event handlers, XML frame scanning, and deep nil safety."
  actions:
    - theme: brand
      text: Get Started
      link: /guide/getting-started
    - theme: alt
      text: Why wowlua-ls?
      link: /guide/why-wowlua-ls

features:
  - title: WoW API out of the box
    details: "9,000+ API stubs for retail, classic, classic era, and WoW Forever - loaded instantly, no setup needed. XML frame scanning types your templates and named frames automatically. Full .toc file editing with hover, completions, and diagnostics."
  - title: Event handlers, fully typed
    details: "SetScript handlers get typed automatically: self, event, and per-event payload params. Narrow event == \"ENCOUNTER_END\" and ... resolves to the exact payload types. Works with custom event systems too."
  - title: Metatable inference
    details: "Understands setmetatable + __index chains, __call, operator metamethods, and self-referential metatables. Your OOP patterns just work - no annotations needed."
  - title: Deep nil safety
    details: "Nil errors are the #1 cause of addon crashes. wowlua-ls tracks nil through every guard - if-checks, assert, early returns, type() tests, and field presence - so you never get false nil warnings, and multi-return values narrow together (check one, the rest come with it). Enable need-check-nil to flag unsafe access before it ships."
  - title: 80+ diagnostics
    details: "Type safety, nil checking, annotation correctness, code quality, and WoW-specific checks like wrong-flavor-api and secret-value misuse. Each one suppressible per-line or per-project. Write custom diagnostic plugins in Lua."
  - title: Cross-file intelligence
    details: "Addon namespace resolution, class inheritance across files, defclass factories, XML templates, and metatable chains - all resolved workspace-wide with parallel scanning. Multi-addon workspaces supported."
  - title: Flavor filtering
    details: "Declare target flavors (retail, classic, classic_era, forever) and get warnings on APIs that don't exist in all your targets. WOW_PROJECT_ID guards and @flavor-narrows are understood."
  - title: Your editor, plus CI
    details: "Install from the VS Code Marketplace, Open VSX, or the JetBrains Marketplace; Zed (as a dev extension), Neovim and any other LSP client work too. wowlua_ls check lints your addon from the command line and exits 1 on diagnostics, ready for CI."
  - title: LuaLS annotation syntax
    details: "Uses the same ---@ annotation syntax you already know, so most of your annotations carry over, and adds powerful WoW-specific extensions on top. It isn't a drop-in LuaLS replacement: see what to change when you switch."
    link: /guide/coming-from-luals
    linkText: Coming from LuaLS
---
