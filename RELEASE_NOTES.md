**New**
- `type-mismatch` now compares classes and table shapes used as type arguments by their fields, and names the fields that differ. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/generics.html#type-argument-checking))
- `return-mismatch` now checks type arguments, such as returning a `Query<ItemRow>` where `Query<BagRow>` is declared. ([docs](https://tradeskillmaster.github.io/wowlua-ls/guide/generics.html#type-argument-checking))

**Bug Fixes**
- `keyof` parameters now check and complete field names for types built by an unannotated function in another file.
- Redefining a method on one object no longer causes a false `redundant-parameter` on calls to that method on other objects of the class.
- `---@type` on a field of one object no longer applies to other objects of the same class.
- `field-type-mismatch` still checks a declared field after a function has been assigned to it.
- `inject-field` now reports a field at its first write, including outside functions, and no longer flags fields added to a class's own table through another variable.
