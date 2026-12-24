---@diagnostic disable: shadowed-local, unused-function, unused-local
---@type EventFrame
local f = nil

f:RegisterEvent("ENCOUNTER_END")
--                ^ hover: (event) ENCOUNTER_END →\n  encounterID: number,\n  encounterName: string,\n  difficultyID: number,\n  groupSize: number,\n  success: number  doc: warcraft.wiki.gg/wiki/ENCOUNTER_END  def: external

f:RegisterEvent("ADDON_LOADED")
--                ^ hover: (event) ADDON_LOADED → addOnName: string  doc: warcraft.wiki.gg/wiki/ADDON_LOADED  def: external

f:RegisterEvent("PLAYER_LOGIN")
--                ^ hover: (event) PLAYER_LOGIN  doc: warcraft.wiki.gg/wiki/PLAYER_LOGIN  def: external

f:RegisterCustomEvent("MY_ADDON_READY")
--                      ^ hover: (event) MY_ADDON_READY → version: string, isDebug: boolean  doc: Custom addon event  def: external

---@param frame EventFrame
---@param eventName WowEvent
local function staticRegister(frame, eventName) end

staticRegister(f, "ENCOUNTER_END")
--                  ^ hover: (event) ENCOUNTER_END →\n  encounterID: number,\n  encounterName: string,\n  difficultyID: number,\n  groupSize: number,\n  success: number  doc: warcraft.wiki.gg/wiki/ENCOUNTER_END  def: external

f:RegisterEvent('ADDON_LOADED')
--                ^ hover: (event) ADDON_LOADED → addOnName: string  doc: warcraft.wiki.gg/wiki/ADDON_LOADED  def: external

f:RegisterEvent("NONEXISTENT_EVENT")
--                ^ hover: <missing>  def: None

f:SetName("hello")
--          ^ hover: <missing>

-- ── Event name completions ──

f:RegisterEvent("")
--               ^ comp: ADDON_LOADED, ENCOUNTER_END, PLAYER_LOGIN

f:RegisterCustomEvent("")
--                     ^ comp: MY_ADDON_READY

staticRegister(f, "")
--                 ^ comp: ADDON_LOADED, ENCOUNTER_END, PLAYER_LOGIN

-- ── SetScript handler contextual typing ──

f:SetScript("OnEvent", function(self, event, ...)
--                              ^ hover: (param) self: EventFrame
--                                       ^ hover: (param) event: WowEvent
--                                              ^ hint: : params<WowEvent>
    local s = self
--        ^ hover: (local) s: EventFrame
    local e = event
--        ^ hover: (local) e: WowEvent
end)

f:SetScript("OnUpdate", function(self, elapsed)
    local dt = elapsed
--        ^ hover: (local) dt: number
end)

-- ── Event-param narrowing: varargs get typed per-event ──

f:SetScript("OnEvent", function(self, event, ...)
    if event == "ENCOUNTER_END" then
        local encounterID, encounterName, difficultyID, groupSize, success = ...
        local id = encounterID
--            ^ hover: (local) id: number
        local name = encounterName
--            ^ hover: (local) name: string
    end
    if event == "ADDON_LOADED" then
        local addOnName = ...
        local n = addOnName
--            ^ hover: (local) n: string
    end
end)

-- ── Varargs hover: event-narrowed scope ──

f:SetScript("OnEvent", function(self, event, ...)
    if event == "ADDON_LOADED" then
        local test = ...
--                   ^ hover: (varargs) ...: string
    end
    if event == "ENCOUNTER_END" then
        local test = ...
--                   ^ hover: (varargs) ...: number, string, number, number, number
    end
end)

-- ── Varargs hover: parameter declaration ──

---@param ... number
local function varargFunc(...)
--                        ^ hover: (param) ...: number
--                           ^ hint: none
    local test = ...
--               ^ hover: (varargs) ...: number
end

local function plainVararg(...)
--                         ^ hover: (param) ...
end

-- ── Alias referencing event type (regression: alias ordering) ──

---@param ev AnyGameEvent
local function handleEvent(ev) end
local _h = handleEvent
--    ^ hover: (local) function _h(ev: AnyGameEvent)

-- ── Standalone function with params<EventType> (no callback/SetScript) ──

---@param action ActionEvent
---@param ... params<ActionEvent>
local function handleAction(action, ...)
--                          ^ hover: (param) action: ActionEvent
    if action == "DO_PROCESS" then
        local success, canRetry = ...
        local s = success
--            ^ hover: (local) s: boolean
        local c = canRetry
--            ^ hover: (local) c: boolean
    end
    if action == "DO_SKIP" then
        local test = ...
--            ^ hover: (local) test: ?
    end
    if action == "DO_RESET" then
        local test = ...
--            ^ hover: (local) test: ?
    end
end

-- ── params<EventType> after an argument with no @param ──

---@class ActionHandler
local ActionHandler = {}

-- The implicit `self` of a colon method
---@param action ActionEvent
---@param ... params<ActionEvent>
function ActionHandler:Method(action, ...)
    if action == "DO_PROCESS" then
--                ^ hover: (event) DO_PROCESS → success: boolean, canRetry: boolean  def: external
        local success, canRetry = ...
--                                ^ hover: (varargs) ...: boolean, boolean
        local s = success
--            ^ hover: (local) s: boolean
        local c = canRetry
--            ^ hover: (local) c: boolean
    end
end

-- An annotated `self`
---@param self ActionHandler
---@param action ActionEvent
---@param ... params<ActionEvent>
function ActionHandler:AnnotatedSelf(action, ...)
    if action == "DO_PROCESS" then
        local s = ...
--            ^ hover: (local) s: boolean
    end
end

-- An unannotated argument
---@param action ActionEvent
---@param ... params<ActionEvent>
function ActionHandler.Static(_, action, ...)
    if action == "DO_PROCESS" then
        local s = ...
--            ^ hover: (local) s: boolean
    end
end

-- Both
---@param action ActionEvent
---@param ... params<ActionEvent>
function ActionHandler:Both(_, _, action, ...)
    if action == "DO_PROCESS" then
        local s = ...
--            ^ hover: (local) s: boolean
    end
end

-- `@param`s written out of order
---@param ... params<ActionEvent>
---@param action ActionEvent
---@param label string
local function handleOutOfOrder(label, action, ...)
    if action == "DO_PROCESS" then
        local s = ...
--            ^ hover: (local) s: boolean
        local l = label
--            ^ hover: (local) l: string
    end
end

-- A generic constrained to the event type
---@generic A: ActionEvent
---@param action A
---@param ... params<A>
function ActionHandler:Generic(_, action, ...)
    if action == "DO_PROCESS" then
        local s = ...
--            ^ hover: (local) s: boolean
    end
end

-- An annotated argument between the event and `...` isn't part of the payload
---@param action ActionEvent
---@param label string
---@param ... params<ActionEvent>
function ActionHandler:Between(action, label, ...)
    if action == "DO_PROCESS" then
        local l = label
--            ^ hover: (local) l: string
        local s, c = ...
--            ^ hover: (local) s: boolean
--               ^ hover: (local) c: boolean
    end
end

-- ── A callback nested in an event branch has its own `...` ──

---@param text string
local function takesText(text) end

---@param event WowEvent
---@param ... params<WowEvent>
function ActionHandler:Nested(event, ...)
    if event == "ENCOUNTER_END" then
        local cb = function(...)
            local text = ...
--                ^ hover: (local) text: ?
--                       ^ hover: (varargs) ...: ?
            takesText(text)
        end
        cb("done")
        local id = ...
--            ^ hover: (local) id: number
    end
end

f:SetScript("OnEvent", function(self, event, ...)
    if event == "ENCOUNTER_END" then
        ---@param ... string
        local cb = function(...)
            local text = ...
--                       ^ hover: (varargs) ...: string
            takesText(text)
        end
        cb("done")
    end
end)

-- ── Named callback params take the payload before `...` does ──

f:SetScript("OnEvent", function(self, event, id, ...)
    local before = id
--        ^ hover: (local) before: ?
    if event == "ENCOUNTER_END" then
        local i = id
--            ^ hover: (local) i: number
        local name, difficulty = ...
--            ^ hover: (local) name: string
--                  ^ hover: (local) difficulty: number
--                               ^ hover: (varargs) ...: string, number, number, number
        takesText(name)
        if id then
            local inner = id
--                ^ hover: (local) inner: number
        end
    elseif event == "ADDON_LOADED" then
        local addOnName = id
--            ^ hover: (local) addOnName: string
        local rest = ...
--            ^ hover: (local) rest: ?
    end
    local after = id
--        ^ hover: (local) after: ?
end)

-- A param with its own annotation keeps it, and still takes its payload position
---@param id string
f:SetScript("OnEvent", function(self, event, id, ...)
    if event == "ENCOUNTER_END" then
        local i = id
--            ^ hover: (local) i: string
        local name = ...
--            ^ hover: (local) name: string
    end
end)

RegisterAction("DO_PROCESS", function(success, ...)
    local canRetry, nothing = ...
--        ^ hover: (local) canRetry: boolean
--                  ^ hover: (local) nothing: ?
--                            ^ hover: (varargs) ...: boolean
end)

-- Event hover in standalone function equality comparison
handleAction("DO_PROCESS")
--            ^ hover: (event) DO_PROCESS → success: boolean, canRetry: boolean

handleAction("DO_SKIP")
--            ^ hover: (event) DO_SKIP

-- ── Generic function with params<T> where T: EventType ──

---@generic A: ActionEvent
---@param action A
---@param ... params<A>
local function handleActionGeneric(action, ...)
--                                 ^ hover: (param) action: A
    if action == "DO_PROCESS" then
        local success, canRetry = ...
        local s = success
--            ^ hover: (local) s: boolean
        local c = canRetry
--            ^ hover: (local) c: boolean
    end
    if action == "DO_SKIP" then
        local test = ...
--            ^ hover: (local) test: ?
    end
end
handleActionGeneric("DO_PROCESS", true, false)
-- NOTE: call-site event hover not yet supported for generic functions
-- (the non-generic handleAction path at line 135 covers this)

-- No doc-func-no-function on @param inside @event blocks (regression test)
---@event ActionEvent "DO_REFRESH"
---@param count number

-- ── Event string hover in equality comparison ──

f:SetScript("OnEvent", function(self, event, ...)
    if event == "ADDON_LOADED" then
--               ^ hover: (event) ADDON_LOADED → addOnName: string  doc: warcraft.wiki.gg/wiki/ADDON_LOADED  def: external
    end
    if event == "ENCOUNTER_END" then
--               ^ hover: (event) ENCOUNTER_END →\n  encounterID: number,\n  encounterName: string,\n  difficultyID: number,\n  groupSize: number,\n  success: number  doc: warcraft.wiki.gg/wiki/ENCOUNTER_END  def: external
    end
    if event ~= "PLAYER_LOGIN" then
--               ^ hover: (event) PLAYER_LOGIN  doc: warcraft.wiki.gg/wiki/PLAYER_LOGIN  def: external
    end
end)

-- ── Batch event declarations via ---| ──

---@param action BatchAction
local function handleBatchHover(action) end

handleBatchHover("BATCH_START")
--                ^ hover: (event) BATCH_START → scanType: string, scanContext: table  def: external

handleBatchHover("BATCH_COMPLETED")
--                ^ hover: (event) BATCH_COMPLETED  def: external

handleBatchHover("BATCH_RESULT")
--                ^ hover: (event) BATCH_RESULT → success: boolean, canRetry: boolean  def: external

handleBatchHover("BATCH_OPTIONAL")
--                ^ hover: (event) BATCH_OPTIONAL → name: string, count?: number  def: external

-- A description after an event's name or payload isn't part of it
---@param event NotedEvent
local function handleNoted(event) end

handleNoted("NOTED_COUNT")
--           ^ hover: (event) NOTED_COUNT → count: number  def: external

handleNoted("NOTED_PAIR")
--           ^ hover: (event) NOTED_PAIR → name: string, ok: boolean  def: external

handleNoted("NOTED_BARE")
--           ^ hover: (event) NOTED_BARE  def: external

---@param event NotedBatch
local function handleNotedBatch(event) end

handleNotedBatch("NOTED_BATCH_ID")
--                ^ hover: (event) NOTED_BATCH_ID → id: number  def: external

handleNotedBatch("NOTED_BATCH_MAP")
--                ^ hover: (event) NOTED_BATCH_MAP → byName: table<string, number>  def: external

-- Completions for batch events
handleBatchHover("")
--                ^ comp: BATCH_COMPLETED, BATCH_FUN_ALIAS, BATCH_FUN_INLINE, BATCH_GENERIC_PARAM, BATCH_MAP, BATCH_OPTIONAL, BATCH_RESULT, BATCH_START

-- params<BatchAction> narrowing
---@param action BatchAction
---@param ... params<BatchAction>
local function handleBatchAction(action, ...)
    if action == "BATCH_START" then
        local scanType, scanContext = ...
        local s = scanType
--            ^ hover: (local) s: string
    end
    if action == "BATCH_RESULT" then
        local success, canRetry = ...
        local s = success
--            ^ hover: (local) s: boolean
        local c = canRetry
--            ^ hover: (local) c: boolean
    end
    if action == "BATCH_COMPLETED" then
        local test = ...
--            ^ hover: (local) test: ?
    end
end

-- ── Parameterized types in event payload narrowing ──

---@param action BatchAction
---@param ... params<BatchAction>
local function handleBatchParamTypes(action, ...)
    if action == "BATCH_GENERIC_PARAM" then
        local iter = ...
        local i = iter
--            ^ hover: (local) i: IteratorObject
-- (base class resolved; type args not substituted by resolve_annotation_type)
    end
    -- issue #60: a table<K,V> / T[] payload param keeps its element types on the
    -- narrowed vararg (previously downgraded to bare "table").
    if action == "BATCH_MAP" then
        local results, ids = ...
        local r = results
--            ^ hover: (local) r: table<string, ScanEntry>
        local d = ids
--            ^ hover: (local) d: number[]
    end
end

-- ── Function-typed event payload params (alias + inline) ──
-- Regression: a payload param typed as an @alias to a fun(...) (or an inline
-- fun(...)) must keep its signature on hover, not decay to bare "function".

handleBatchHover("BATCH_FUN_ALIAS")
--                ^ hover: (event) BATCH_FUN_ALIAS → prepareFunc: PrepareFunc  def: external

---@param action BatchAction
---@param ... params<BatchAction>
local function handleBatchFunPayload(action, ...)
    if action == "BATCH_FUN_ALIAS" then
        local prepareFunc = ...
        local pf = prepareFunc
--            ^ hover: (local) function pf(self: table, button: table)
    end
    if action == "BATCH_FUN_INLINE" then
        local onDone = ...
        local cb = onDone
--            ^ hover: (local) function cb(ok: boolean)\n-> number
    end
end

-- Named-param callback form keeps the alias signature too.
RegisterFunPayload("BATCH_FUN_ALIAS", function(prepareFunc)
    local pf = prepareFunc
--        ^ hover: (local) function pf(self: table, button: table)
end)

-- ── Inline params on single @event ──

---@param ev InlineEvent
local function handleInlineHover(ev) end

handleInlineHover("INLINE_ONE")
--                 ^ hover: (event) INLINE_ONE → code: number  def: external

handleInlineHover("INLINE_TWO")
--                 ^ hover: (event) INLINE_TWO → x: string, y: boolean  def: external

handleInlineHover("INLINE_NONE")
--                 ^ hover: (event) INLINE_NONE  def: external

handleInlineHover("")
--                 ^ comp: INLINE_NONE, INLINE_ONE, INLINE_TWO

-- ── Inline callback varargs typed from a bound event-name generic ──

RegisterAction("DO_PROCESS", function(...)
    local first = ...
--                ^ hover: (varargs) ...: boolean, boolean
    local s = first
--        ^ hover: (local) s: boolean
end)

RegisterAction("DO_SKIP", function(...)
    local test = ...
--               ^ hover: (varargs) ...: ?
end)

-- Colon-syntax: self_offset shifts param_annotations index
---@type EventFrame
local ef = nil
ef:OnAction("DO_PROCESS", function(...)
    local a = ...
--            ^ hover: (varargs) ...: boolean, boolean
    local b = a
--        ^ hover: (local) b: boolean
end)

-- ── Inline callback NAMED params typed from a bound event-name generic ──
-- (regression: a callback written as `function(foo)` rather than `function(...)`
--  still types its named params positionally from the event payload)

RegisterAction("DO_PROCESS", function(success, canRetry)
    local s = success
--        ^ hover: (local) s: boolean
    local c = canRetry
--        ^ hover: (local) c: boolean
end)

-- Fewer named params than the payload: only the first is bound.
RegisterAction("DO_PROCESS", function(first)
    local f = first
--        ^ hover: (local) f: boolean
end)

-- Event with no payload: a named param stays untyped.
RegisterAction("DO_SKIP", function(nothing)
    local n = nothing
--        ^ hover: (local) n: ?
end)

-- Colon-syntax method variant types named params positionally too.
ef:OnAction("DO_PROCESS", function(ok, retry)
    local o = ok
--        ^ hover: (local) o: boolean
    local r = retry
--        ^ hover: (local) r: boolean
end)

-- ── Annotation with named params before ...params<E> (vararg_pos > 0) ──
-- The callback annotation `fun(label: string, ...params<E>)` means the first
-- inline param is typed from the annotation ("label: string") and params after
-- that position map to the event payload.
RegisterLabeled("DO_PROCESS", function(lbl, success, canRetry)
    local l = lbl
--        ^ hover: (local) l: string
    local s = success
--        ^ hover: (local) s: boolean
    local c = canRetry
--        ^ hover: (local) c: boolean
end)

-- The AceEvent handler shape `function(event, ...)`: the callback's leading param
-- is typed as the event type (decays to string) and the payload follows it, so an
-- inline handler gets both the event name and its payload typed. This is exactly
-- what the built-in AceEvent-3.0 `RegisterEvent` stub relies on.
RegisterEventShaped("DO_PROCESS", function(event, success, canRetry)
    local e = event
--        ^ hover: (local) e: string
    local s = success
--        ^ hover: (local) s: boolean
    local c = canRetry
--        ^ hover: (local) c: boolean
end)

-- Repeated `_` params are each typed from their own payload position, and `_`
-- in the body is the last one.
RegisterFunPayload("BATCH_START", function(_, _)
--                                         ^ hover: (param) _: string
--                                            ^ hover: (param) _: table
    local ctx = _
--        ^ hover: (local) ctx: table
end)

-- ── Event-name string hover/def resolves through a generic constraint ──
-- (regression: `@param event E` with `@generic E: ActionEvent` should still
--  hover the event-name argument as an event, via E's constraint)
RegisterAction("DO_PROCESS", function() end)
--               ^ hover: (event) DO_PROCESS → success: boolean, canRetry: boolean  def: external
ef:OnAction("DO_PROCESS", function() end)
--            ^ hover: (event) DO_PROCESS → success: boolean, canRetry: boolean  def: external
