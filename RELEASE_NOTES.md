**Bug Fixes**
- A frame's own mixins now override the templates it inherits, as in the game, which removes false `redundant-parameter` warnings.
- Assigning to a field a built-in API declares no longer replaces that API's type everywhere.

**Improvements**
- Fields another file sets from a function call or a local are now typed instead of `any`.
- Fields that Blizzard's FrameXML mixins set in their methods are now typed.
