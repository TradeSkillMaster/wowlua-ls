**Bug Fixes**
- `@param ... params<MyEvent>` now types `...` in methods, and in functions with an unannotated parameter before the event.
- In an event handler that names some of the payload, such as `function(self, event, id, ...)`, `...` now has the types of the values after `id`.
- A function nested inside an `if event == "..."` block no longer gets the event's types for its own `...`.
