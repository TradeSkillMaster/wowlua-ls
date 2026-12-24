# Event Payloads

WoW events carry payloads, and wowlua-ls knows the payload of every built-in event: handlers get typed parameters, and hovering an event name shows its payload. The `@event` annotation declares payloads for your own events.

## SetScript handler typing

Inline handlers passed to `SetScript` are typed automatically:

```lua
local f = CreateFrame("Frame")
f:SetScript("OnEvent", function(self, event, ...)
    -- self: Frame
    -- event: string

    if event == "ENCOUNTER_END" then
        local encounterID, encounterName, difficultyID, groupSize, success = ...
        -- encounterID: number
        -- encounterName: string
        -- difficultyID: number
        -- groupSize: number
        -- success: number
    end

    if event == "ADDON_LOADED" then
        local addOnName = ...
        -- addOnName: string
    end
end)
```

### What gets typed

1. **`self`**: the receiver's type. In `myButton:SetScript(...)`, where `myButton` is a `Button`, `self` is `Button`.

2. **`event`**: typed as `string` (the `FrameEvent` alias).

3. **Varargs (`...`)**: when you narrow `event` to a specific string literal with `if event == "X" then`, all `...` expressions inside that branch resolve to the event's declared payload types.

4. **Named params**: if your callback declares named parameters beyond `event` (e.g. `function(self, event, encounterID, encounterName)`), those params also get typed when `event` is narrowed.

### Other script types

Each script type has its own typed handler signature:

```lua
f:SetScript("OnUpdate", function(self, elapsed)
    -- elapsed: number
end)

f:SetScript("OnClick", function(self, button, down)
    -- button: string, down: boolean
end)

f:SetScript("OnSizeChanged", function(self, width, height)
    -- width: number, height: number
end)

f:SetScript("OnShow", function(self)
    -- no extra params
end)
```

## Built-in WoW events

All 1,000+ WoW API events are pre-loaded from [Ketho's vscode-wow-api](https://github.com/Ketho/vscode-wow-api) data. Hovering a WoW event name in a `RegisterEvent` call shows its payload:

```lua
frame:RegisterEvent("ENCOUNTER_END")
--                   ^ (event) ENCOUNTER_END →
--                       encounterID: number,
--                       encounterName: string,
--                       difficultyID: number,
--                       groupSize: number,
--                       success: number,
--                       encounterUnitStatus: EncounterUnitStatus[]
```

## How event hover works

Event hover activates when a string literal is passed to a function whose parameter is typed with an event type name. The built-in WoW events use the type `FrameEvent` (matching Ketho's stubs):

```lua
---@param eventName FrameEvent
function Frame:RegisterEvent(eventName) end
```

For type checking, event type names like `FrameEvent` are just `string`.

## Declaring custom events (`@event`)

You can declare your own event types for addon-internal messaging systems:

```lua
---@event MyAddonEvent "SCAN_COMPLETE"
---@param itemCount number
---@param elapsed number

---@event MyAddonEvent "SCAN_FAILED"
---@param reason string

---@event MyAddonEvent "CONFIG_CHANGED"
```

Each `@event` block declares one event, its name quoted, under a named event type. The `@param` lines below it describe the event's payload (`name?` for an optional one); an event with no `@param` lines has an empty payload. The payload can also go on the `@event` line itself, after `->`, so `SCAN_FAILED` could be written as:

```lua
---@event MyAddonEvent "SCAN_FAILED" -> reason: string
```

### Batch declarations with `---|`

For many events of one type, use `---|` continuation lines:

```lua
---@event MyAddonEvent
---| "SCAN_COMPLETE" -> itemCount: number, elapsed: number
---| "SCAN_FAILED" -> reason: string
---| "CONFIG_CHANGED"
```

Each `---|` line declares one event. After the quoted event name, use `->` followed by comma-separated `name: type` pairs to declare inline parameters. Events with no `->` have an empty payload. Optional parameters use `name?: type`. Both forms can coexist in the same file.

### Using custom event types for hover

Once declared, the event type name can be used as a parameter type for hover info:

```lua
---@param eventName MyAddonEvent
function MyAddon:RegisterCallback(eventName) end

-- Hovering "SCAN_COMPLETE" shows the payload
MyAddon:RegisterCallback("SCAN_COMPLETE")
```

### Full handler typing with `params<EventType>`

To get SetScript-style handler typing for your own event system, use `...params<EventType>` in a callback overload:

```lua
---@class MyEventFrame
local MyEventFrame = {}

---@overload fun(self: MyEventFrame, event: "OnMessage", handler: fun(self: MyEventFrame, event: MyAddonEvent, ...params<MyAddonEvent>))
---@overload fun(self: MyEventFrame, event: "OnTick", handler: fun(self: MyEventFrame, dt: number))
---@param event string
---@param handler function
function MyEventFrame:On(event, handler) end
```

Now handlers get full typing:

```lua
obj:On("OnMessage", function(self, event, ...)
    if event == "SCAN_COMPLETE" then
        local itemCount, elapsed = ...
        -- itemCount: number, elapsed: number
    end
end)

obj:On("OnTick", function(self, dt)
    -- dt: number
end)
```

`...params<MyAddonEvent>` types the callback's varargs from the payload of whichever event its `MyAddonEvent`-typed parameter is narrowed to with `==`. Parameters the callback names in place of the varargs are typed the same way: in `function(self, event, itemCount, ...)`, `itemCount` is the first payload value and `...` holds the rest. The built-in `SetScript("OnEvent", ...)` works the same way.

### Register-by-name with `@generic E: EventType`

For a register-by-name API, where the caller passes one event name and a callback for that event alone, bind a generic to the event name and project it into the callback's varargs:

```lua
---Registers an event callback for a single event.
---@generic E: FrameEvent
---@param event E
---@param callback fun(...params<E>)
function Event.Register(event, callback) end
```

Calling with a string-literal event name types the callback's `...` from that event's payload, with no comparison needed in the body:

```lua
Event.Register("BAG_UPDATE", function(...)
    local bagID = ...
    -- bagID: Enum.BagIndex
end)

Event.Register("CHAT_MSG_CHANNEL", function(...)
    local text = ...
    -- text: secret<string>
end)
```

Chat text can be a [secret value](/guide/secrets) on retail, so `text` is `secret<string>`.

The constraint can be any event type, not just `FrameEvent`. If the event name is not a string literal, or names an event with no payload, the varargs are untyped (`?`).

The callback may also declare **named parameters** instead of `...`; they are typed
positionally from the payload:

```lua
Event.Register("CHAT_MSG_CHANNEL", function(text)
    -- text: secret<string>
end)
```

The callback signature may also carry a **leading parameter typed as the event type**
before the payload: `fun(event: FrameEvent, ...params<E>)`. That parameter is the event
name (a `string`), and the payload maps onto the parameters after it:

```lua
---@generic E: FrameEvent
---@param event E
---@param callback fun(event: FrameEvent, ...params<E>)
function Event.Register(event, callback) end

Event.Register("BAG_UPDATE", function(event, bagID)
    -- event: string
    -- bagID: Enum.BagIndex
end)
```

The built-in **AceEvent-3.0** stub uses this shape, so an inline function passed to
`self:RegisterEvent("BAG_UPDATE", function(event, ...) end)` gets its `event` and
payload parameters typed. A string handler name (or the omitted-callback form, where
the event name doubles as the method) resolves to a method on the receiver via
[`keyof self`](/reference/annotations#keyof-t).

#### Typing a named handler method's parameters

A method registered **by name** gets its parameters typed from the event payload too.
It's called like the inline callback, so it receives `(self, event, ...payload)`:

```lua
---@class MyAddon : AceEvent-3.0
local MyAddon = {}

function MyAddon:OnBagUpdate(event, bagID)
    -- event: string
    -- bagID: Enum.BagIndex   ← typed from the BAG_UPDATE payload
end

MyAddon:RegisterEvent("BAG_UPDATE", "OnBagUpdate")
```

This applies only to **same-file** registrations of methods with **unannotated**
parameters (an explicit `@param` always wins). A method registered for two events with
**differing** payloads is left untyped.

#### Handlers owned by an argument (not `self`)

Some libraries register through a plain function that takes the addon object as an
**argument** rather than as `self`. Type the handler-name parameter as `keyof T`, where
`T` is the argument holding the object, and project the payload with a `fun(...params<E>)`
overload:

```lua
---@generic T
---@generic E: MyAddonEvent
---@overload fun(addonObject: T, event: E, callbackName: keyof T)
---@param addonObject T
---@param event E
---@param callbackName fun(...params<E>)
function Lib.RegisterCallback(addonObject, event, callbackName) end
```

The handler name then resolves on `addonObject`, so it's typed, navigable, and
payload-projected like the `keyof self` form:

```lua
---@class MyAddon
local MyAddon = {}

function MyAddon.OnScanComplete(itemCount, elapsed)
    -- itemCount, elapsed ← typed from the SCAN_COMPLETE payload
end

Lib.RegisterCallback(MyAddon, "SCAN_COMPLETE", "OnScanComplete")
```

This handler is called directly (`callback(...payload)`), not as a method, so the
payload maps straight onto its parameters, with no leading `self` or `event`.
