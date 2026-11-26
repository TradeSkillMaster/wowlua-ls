---@diagnostic disable: unused-local, unused-function, undefined-global
-- Text after a complete type on `@type`, `@alias`, `@class` and `@cast` is a
-- description, as it is on `@param`/`@field`/`@return`, whether it starts with
-- `#`, `--` or nothing. Glued onto the type, it left aliases undefined, gave
-- `undefined-doc-name`/`undefined-doc-class`, or dropped a `@type` silently.

-- ── @alias ─────────────────────────────────────────────────────────────────

---@alias AssetId number FileID
---@alias ConnKind number 1=IPv4, 2=IPv6
---@alias Ratio number [0.0 - 1.0]
---@alias Guid string unique id of a unit (GUID)
---@alias DashNote number -- a dashed note
---@alias HashNote number # a hashed note
---@alias AtNote number @ an at-marked note
---@alias Choice "left" | "right" the side to anchor
---@alias Converter fun(x: number): string -- turns a number into text
---@alias SpacedRet fun(x: number) : string the return type survives the space
---@alias Box<T> {value: T} a boxed value

---@type AssetId
--       ^ hover: (alias) AssetId = number
local asset = 1

---@type ConnKind
--       ^ hover: (alias) ConnKind = number
local conn = 1

---@type Ratio
--       ^ hover: (alias) Ratio = number
local ratio = 0.5

---@type Guid
--       ^ hover: (alias) Guid = string
local guid = ""

---@type DashNote
--       ^ hover: (alias) DashNote = number
local dashed = 1

---@type HashNote
--       ^ hover: (alias) HashNote = number
local hashed = 1

---@type AtNote
--       ^ hover: (alias) AtNote = number
local atted = 1

---@type Choice
--       ^ hover: (alias) Choice = "left" | "right"
local side = "left"

---@type Converter
--       ^ hover: (alias) Converter = fun(x: number): string
local conv

---@type SpacedRet
--       ^ hover: (alias) SpacedRet = fun(x: number): string
local spaced

-- A `fun` returning a bracketed type keeps the returns after it
---@alias RowsGetter fun(q: string): string[], number the rows and their count
---@type RowsGetter
local getRows
local rowList, rowTotal = getRows("x")
--    ^ hover: (local) rowList: string[]
--             ^ hover: (local) rowTotal: number

---@type Box<number>
local boxed = { value = 1 }
local bv = boxed.value
--    ^ hover: (local) bv: number

-- A name-only alias whose line carries only a description takes its members
-- from the `---|` lines, as it does with a `#` description.
---@alias Direction -- which way to scroll
---| "up"
---| "down"

---@type Direction
--       ^ hover: (alias) Direction = "up" | "down"
local dir = "up"

-- ── @type ──────────────────────────────────────────────────────────────────

--- @type number? the time at which the last sound was played
local lastPlayed = nil
--    ^ hover: (local) lastPlayed: number?

---@type number -- the count
local count
--    ^ hover: (local) count: number

---@type number # the count
local hashCount
--    ^ hover: (local) hashCount: number

---@type string|number the key, either form
local key
--    ^ hover: (local) key: string | number

---@type table<string, number> scores by name
local scores
--    ^ hover: (local) scores: table<string, number>

-- Extra spaces after `|` or a return colon stay inside the type
---@type string |  number the key, padded
local paddedKey
--    ^ hover: (local) paddedKey: string | number

---@type fun(x: number):  string the formatter
local paddedFormat
local paddedText = paddedFormat(1)
--    ^ hover: (local) paddedText: string

---@type fun(x: number) : boolean -- predicate
local pred
--    ^ hover: (local) function pred(x: number)\n-> boolean

local trailing ---@type string -- trailing, on the same line
--    ^ hover: (local) trailing: string

-- Multi-target `@type` with a description after the last type
---@type string, number -- name and level
local who, lvl
--    ^ hover: (local) who: string
--         ^ hover: (local) lvl: number

local settings = {
    ---@type number? -- unset until loaded
    delay = nil,
    label = nil, ---@type string the shown label
}
local sd = settings.delay
--    ^ hover: (local) sd: number?
local sl = settings.label
--    ^ hover: (local) sl: string

-- A table constructor's own `@type` on its opening line
local tagged = { ---@type TaggedThing -- the tagged thing
}
local tg = tagged
--    ^ hover: (local) tg: TaggedThing

---@class TaggedThing

-- ── @cast ──────────────────────────────────────────────────────────────────

local function makeList() return {} end

---@cast makeList fun(): table[] -- https://example.com/docs
local list = makeList()
--    ^ hover: (local) list: table[]

---@type string|number|nil
local castDash = nil
---@cast castDash string -- now a string
print(castDash)
--    ^ hover: (local) castDash: string

---@type string|number|nil
local castHash = nil
---@cast castHash string # now a string
print(castHash)
--    ^ hover: (local) castHash: string

---@type string|number|nil
local castBare = nil
---@cast castBare string now a string
print(castBare)
--    ^ hover: (local) castBare: string

---@type string|nil
local castRemove = nil
---@cast castRemove -nil -- known to be set here
print(castRemove)
--    ^ hover: (local) castRemove: string

---@type string
local castAdd = ""
---@cast castAdd +number -- may also be a number
print(castAdd)
--    ^ hover: (local) castAdd: string | number

---@type string|number|nil
local castBlock = nil
--[[@cast castBlock string -- now a string]]
print(castBlock)
--    ^ hover: (local) castBlock: string

-- ── @class ─────────────────────────────────────────────────────────────────

---@class Shape
---@field sides number

---@class Mover
---@field speed number

---@class Square : Shape -- a four-sided shape
---@class Triangle : Shape the three-sided shape
---@class Rhombus : Shape # a slanted square
---@class Car : Shape, Mover -- has sides and moves
---@class Boat : Shape & Mover floats, too
---@class Raft : Shape &  Mover drifts
---@class Registry : table<string, number> scores keyed by name
---@class (partial) Notes -- declared in parts
---@class Plain the class's description

---@type Square
local sq
local sqSides = sq.sides
--    ^ hover: (local) sqSides: number

---@type Triangle
local tri
local triSides = tri.sides
--    ^ hover: (local) triSides: number

---@type Rhombus
local rh
local rhSides = rh.sides
--    ^ hover: (local) rhSides: number

---@type Car
local car
local carSpeed = car.speed
--    ^ hover: (local) carSpeed: number

---@type Boat
local boat
local boatSpeed = boat.speed
--    ^ hover: (local) boatSpeed: number

---@type Raft
local raft
local raftSpeed = raft.speed
--    ^ hover: (local) raftSpeed: number

---@type Registry
local reg
for regKey, regVal in pairs(reg) do
    print(regKey, regVal)
    --    ^ hover: (local) regKey: string
    --            ^ hover: (local) regVal: number
end

-- A primitive parent is still rejected, description or not
---@class Weight : number -- in grams
-- ^ diag: invalid-class-parent

-- ── @field / @param: `fun(...) : R` with a space before the colon ──────────

---@class Handlers
---@field onClick fun(button: string) : boolean whether it was handled
---@field onDrag fun(x: number, y: number) : number, number
local handlers = {}

local handled = handlers.onClick("LeftButton")
--    ^ hover: (local) handled: boolean
local dx, dy = handlers.onDrag(1, 2)
--    ^ hover: (local) dx: number
--        ^ hover: (local) dy: number

---@param cb fun(n: number) : string the formatter
local function format(cb)
    local formatted = cb(1)
    --    ^ hover: (local) formatted: string
end

-- ── Only a description is no type ──────────────────────────────────────────

---@type -- forgot the type
-- ^ diag: malformed-annotation
local untyped = nil

---@type string|nil
local castNothing = nil
---@cast castNothing -- forgot the type
-- ^ diag: malformed-annotation

---@alias NoType -- forgot the type
-- ^ diag: malformed-annotation

---@class Builder
local Builder = {}

---@param fieldKey string
---@builds-field 1 -- forgot the type
-- ^ diag: malformed-annotation
---@return self
function Builder:Add(fieldKey) return self end

---@param frame table
---@narrows-arg -- forgot the index
-- ^ diag: malformed-annotation
local function narrowNothing(frame) end

---@class Lock<T>
local Lock = {}

---@requires T -- forgot the constraint
-- ^ diag: malformed-annotation
function Lock:Open() end

---@return boolean
---@flavor-narrows -- forgot the flavors
-- ^ diag: malformed-annotation
local function guardNothing() return true end

-- A flavor name after the list is a missing comma, not a description
---@return boolean
---@flavor-narrows retail classic
-- ^ diag: malformed-annotation ~missing a ','
local function guardMissingComma() return true end

---@class Pair
---@field first number?
---@field second number?
---@correlated first -- forgot the other field
-- ^ diag: malformed-annotation

-- ── @generic ───────────────────────────────────────────────────────────────

---@generic T -- the element type
---@param value T
---@return T
local function identity(value) return value end
local idNum = identity(5)
--    ^ hover: (local) idNum: number

---@generic T the element type
---@param value T
---@return T
local function identityBare(value) return value end
local idStr = identityBare("a")
--    ^ hover: (local) idStr: string

---@generic T # the element type
---@param value T
---@return T
local function identityHash(value) return value end
local idBool = identityHash(true)
--    ^ hover: (local) idBool: true

-- A description after the last of several, one of them constrained
---@generic K: string, V -- the key and the value
---@param itemKey K
---@param value V
---@return V
local function pick(itemKey, value) return value end
local picked = pick("a", 5)
--    ^ hover: (local) picked: number

-- A colon in the description names no constraint
---@generic T the value: anything at all
---@param value T
---@return T
local function passThrough(value) return value end
local passed = passThrough(1)
--    ^ hover: (local) passed: number

-- A constraint's own commas don't end it
---@generic T: table<string, number> the scores by name
---@param scoreMap T
---@return T
local function keepScores(scoreMap) return scoreMap end
local badScores = keepScores("x")
--                           ^ diag: generic-constraint-mismatch

-- A `fun` constraint's return ends at the comma that starts the next entry
---@generic F: fun(): boolean, R -- the check and the fallback's type
---@param check F
---@param fallback R
---@return R
local function orElse(check, fallback) return fallback end
local orElseResult = orElse(function() return true end, 1)
--    ^ hover: (local) orElseResult: number

-- A method's `@generic` naming the class's own parameter is still redundant
---@class Stack<T>
local Stack = {}

---@param value T
---@generic T -- the pushed value
function Stack:Push(value) end
-- ^ diag: redundant-class-generic

-- ── @overload ──────────────────────────────────────────────────────────────

---@overload fun(x: number): number -- the number form
---@param x string
---@return string
local function describe(x) return x end
local described = describe(5)
--    ^ hover: (local) described: number

---@overload fun(x: boolean): boolean the flag form
---@param x string
---@return string
local function describeFlag(x) return x end
local flagged = describeFlag(true)
--    ^ hover: (local) flagged: boolean

-- ── @requires ──────────────────────────────────────────────────────────────

---@class Toggle<T>
local Toggle = {}

---@requires T: boolean -- only a boolean toggle flips
---@return self<boolean>
function Toggle:Flip() return self end

---@type Toggle<boolean>
local boolToggle = {}
local flipped = boolToggle:Flip()
--    ^ hover: (local) flipped: Toggle<boolean>

---@type Toggle<string>
local strToggle = {}
local flippedStr = strToggle:Flip()
--                           ^ diag: param-constraint-mismatch

-- ── Builders: @builds-field / @built-name ─────────────────────────────────

---@class FormSchema
local FormSchema = {}

---@built-name 1 -- the form's type name
---@return self
function FormSchema.Create(name) return FormSchema end

---@param fieldKey string
---@builds-field 1 string -- a text field
---@return self
function FormSchema:AddText(fieldKey) return self end

---@param fieldKey string
---@builds-field 1 number the field's count
---@return self
function FormSchema:AddCount(fieldKey) return self end

---@return built
function FormSchema:Build() return {} end

local form = FormSchema.Create("SignupForm"):AddText("title"):AddCount("seats"):Build()
--    ^ hover: (local) form: SignupForm {
local formTitle = form.title
--    ^ hover: (local) formTitle: string
local formSeats = form.seats
--    ^ hover: (local) formSeats: number

-- ── @type-narrows ──────────────────────────────────────────────────────────

---@class Pet
---@field name string
local Pet = {}

---@class Parrot : Pet
---@field words string

---@class Hamster : Pet
---@field wheel boolean

---@type-narrows Parrot -- self is a Parrot when true
---@return boolean
function Pet:IsParrot() return false end

---@param pet Pet
---@param className string
---@type-narrows 1 2 the pet is that class when true
---@return boolean
local function petIs(pet, className) return true end

---@param pet Pet
local function describePet(pet)
    if pet:IsParrot() then
        local parrot = pet
        --    ^ hover: (local) parrot: Parrot  def: local
    end
    if petIs(pet, "Hamster") then
        local hamster = pet
        --    ^ hover: (local) hamster: Hamster  def: local
    end
end

-- ── @stores-into / @narrows-arg ────────────────────────────────────────────

---@generic T
---@param into T[]
---@param value T
---@stores-into 1 -- appends the value
local function append(into, value) end

local function collectNames()
    local names = {}
    append(names, "a")
    return names
    --     ^ hover: (local) names: string[]
end

---@generic T, ...M
---@narrows-arg 1 -- the object takes on the mixins
---@param object T
---@param ... any
---@return T & ...M
local function mixInto(object, ...) return object end

-- ── @constructor ───────────────────────────────────────────────────────────

-- The fields a constructor assigns aren't injected
---@class Tally
---@field total number
local Tally = {}

---@constructor -- sets up the tally
function Tally:Prepare()
    self._entries = {}
end

---@class Ledger
---@constructor Open -- the method that sets it up
---@field total number
local Ledger = {}

function Ledger:Open()
    self._lines = {}
end

-- ── Lists of names: @correlated / @flavor-narrows ─────────────────────────

---@class Span
---@field low number?
---@field high number?
---@correlated low, high -- set together

---@class Window
---@field opens number?
---@field closes number?
---@correlated opens, closes the hours, both or neither

---@return boolean
---@flavor-narrows retail -- only the retail client
local function isRetailClient() return true end
