**Bug Fixes**
- The language server no longer shuts down when it hits an internal error. If one file can't be analyzed, everything else keeps working, and the editor tells you which file had the problem.
- Fixed crashes with annotations that use non-English names, with very long or deeply nested code, and with very large data files.
- Go to definition, Find References and similar features now land on the right line in files with unsaved changes.
- Go to definition now works on FrameXML mixin methods inherited through `CreateFromMixins`.
- Comments after an annotation's type no longer break the annotation. For example, `---@alias AssetId number FileID` now works.
- Files saved in other encodings, or with a byte order mark, are now analyzed. Files that can't be read at all are named in a warning.
- Fixed duplicate entries for one file when the editor spells its path in more than one way, and a hang when a workspace has looping symlinks.
- A frame created by name and stored in a local now sees the fields other files add to it, and the reverse.
- A file that resets a built-in global to `nil` (for example, to undo a hook) no longer loses that global's type.
- An addon's saved variables can now be used from any addon in the workspace, such as a separate options addon.
- Fixed false positives in `duplicate-set-field`, `wrong-flavor-api`, and in nil checks across multiple return values.
- TOC file-path completion now uses the slash style you typed.

**New**
- Linux Arm support: the VS Code extension and JetBrains plugin now include a server for Arm Linux, including dev containers on Apple silicon and WSL on Windows on Arm. On other platforms, you can now point the editor at a server you built yourself. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/getting-started.html#platforms-without-a-bundled-server))
- Mistakes in `.wowluarc.json`, such as invalid JSON, unknown settings or misspelled diagnostic codes, are now shown as errors and warnings in the file. Config changes take effect on save in every editor. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/configuration.html#mistakes-in-a-config))
- WoW strings the game reads in any case are now accepted in any case, such as `frame:SetPoint("topleft")`. You can mark your own string types the same way with `@alias (case-insensitive)`. ([docs](https://tradeskillmaster.github.io/wowlua-ls/reference/annotations.html#case-insensitive-aliases))
- A helper function that applies a mixin to a frame now returns a frame with that mixin's methods, with no annotations needed. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/classes.html#mixin-createfrommixins-createandinitfrommixin))
- Ace3 libraries embedded with `:Embed(obj)` now give `obj` the library's methods. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/classes.html#embedding-libraries-via-varargs))
- Better AceGUI support: the built-in widgets' sub-frames are typed, and so are custom widgets you register.
- VS Code: a new **WoW Lua: Restart Language Server** command.

**Improvements**
- Fewer secret-value warnings:
  - Flavor checks such as `WOW_PROJECT_ID == WOW_PROJECT_MAINLINE` are respected.
  - Simple wrapper functions around `issecretvalue` work as guards without annotations.
  - Repeated uses of the same value are combined into one warning.
- `returns<F>` now keeps all of the function's return values. The `multi-return-projection` diagnostic is gone, so remove it from any `@diagnostic` comments or config.
- Lua plugins now run in a locked-down sandbox with no file or system access, plus CPU and memory limits. Plugins that use `coroutine`, `loadstring`, `getfenv`/`setfenv` or `math.random` will need updating.
- Uses less memory at startup.
- Building from source without Git LFS now fails right away with a clear message.
- The VS Code extension now requires VS Code 1.85 or newer. The JetBrains plugin has its proper icon.

**Docs**
- New [Coming from LuaLS](https://tradeskillmaster.github.io/wowlua-ls/guide/coming-from-luals.html) guide.
- Every diagnostic now has a section in the diagnostics guide, and wrong examples in the guides are fixed.
