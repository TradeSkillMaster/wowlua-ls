**New**
- A table filled with `t[key] = value` gets its key and value types from what you write into it. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/why-wowlua-ls.html#map-inference))
- A method that overrides an annotated one takes its parameter types, so you don't need to repeat the `@param`s. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/classes.html#overriding-methods))
- `@param ... K` with `@return ...T[K]` returns one typed value for each key you pass. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/generics.html#variadic-keys))
- `{@link Name}` in a description becomes a clickable link. ([docs](https://tradeskillmaster.github.io/wowlua-ls/reference/annotations.html))
- Names in `@see` comments are clickable, and support hover and go-to-definition. ([docs](https://tradeskillmaster.github.io/wowlua-ls/reference/annotations.html))

**Bug Fixes**
- Functions added to a global table through a local alias (`local MyAddon = MyAddon`) keep their annotations in other files. (#70)
- A global frame with methods of its own no longer loses its built-in `Frame` methods in other files. (#71)
- Added missing returns and parameters to Classic functions such as `GetProfessions`. (#74)
- On Windows, files in a library folder outside the project (`"library": ["../shared"]`) no longer get diagnostics. (#75)

**Improvements**
- Absolute paths in `.toc`, XML and `.wowluarc.json` files are no longer followed; use a relative path like `../shared` for `library` and `plugins`.
- Updated dependencies with known security vulnerabilities.
