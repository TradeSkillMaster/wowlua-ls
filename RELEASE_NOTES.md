**New**
- `type-mismatch` now checks number literals against number-literal types. Passing `4` to a `1|2|3` parameter is flagged, while `1.0` and `0x1` still match `1`. String and number literals are now also checked against literal types in `@return` (`return-mismatch`, `grouped-return-mismatch`), `@field` (`field-type-mismatch`) and `@type` (`assign-type-mismatch`). A literal argument also selects the overload whose literal parameter it matches. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/diagnostics.html#type-mismatch))

**Bug Fixes**
- A `---@type` on a namespace field written in a method (`self.db = MySavedDB`) now types that field in the addon's other files too, including files that write fields through it.
- A library's `for db in ...` loop that writes fields through its loop variable no longer creates a `db` class, which could give an addon's `ns.db` the wrong type. Assigning to a loop variable no longer creates a global.
- `ColorPickerFrame` no longer has `r`, `g` and `b` fields that the game's frame doesn't have, so reading them is now flagged as `undefined-field`.
