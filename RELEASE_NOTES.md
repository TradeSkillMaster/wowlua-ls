**Bug Fixes**
- A method defined on a call's result (`local ListLayout = CreateFromMixins(LayoutBase)`, then `function ListLayout:Init()`) now belongs to that result. It no longer adds to, or replaces a same-named method on, the mixin or class the call returned.
- `GetUnitName("player")` is no longer flagged as possibly secret. Blizzard UI functions that pass a unit on to `UnitName` and similar APIs now keep those APIs' exceptions for units whose values are never secret.
- More Blizzard UI functions now have return types, including ones that return the result of a Blizzard UI function defined in another file.
