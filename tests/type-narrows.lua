---@diagnostic disable: undefined-global, unused-function, unused-local
-- Tests for @type-narrows custom type guard narrowing

---@class Animal
---@field name string

---@class Dog : Animal
---@field breed string

---@class Cat : Animal
---@field indoor boolean

---@class TypeChecker
local TypeChecker = {}

---@param element Animal
---@param typeName string
---@type-narrows 1 2
---@return boolean
---@diagnostic disable-next-line: missing-return
function TypeChecker.IsType(element, typeName) end

-- Alias whose type_source doesn't resolve to a table directly, but the
-- name matches the known @class "TypeChecker". Simulates patterns like
-- `local UIElements = lib:Include("UIElements")`.
local TypeCheckerAlias = TypeChecker

-- ── Then-branch narrowing ────────────────────────────────────────────────────

---@param x Animal
local function test_then_branch(x)
    if TypeChecker.IsType(x, "Dog") then
        local b = x.breed
        --          ^ hover: (field) breed: string  def: local
    end
    local n = x.name
    --          ^ hover: (field) name: string  def: local
end

-- ── Early-exit narrowing (not + return) ──────────────────────────────────────

---@param x Animal
local function test_early_exit(x)
    if not TypeChecker.IsType(x, "Dog") then return end
    local b = x.breed
    --          ^ hover: (field) breed: string  def: local
end

-- ── No narrowing in else branch ──────────────────────────────────────────────

---@param x Animal
local function test_else_branch(x)
    if TypeChecker.IsType(x, "Dog") then
        local b = x.breed
        --          ^ hover: (field) breed: string
    else
        local n = x.name
        --          ^ hover: (field) name: string
    end
end

-- ── Else-branch type() narrowing strips checked type from union ─────────────

---@param val string|number
local function else_branch_type_narrow(val)
    if type(val) == "string" then
        local s = val
        --    ^ hover: (local) s: string
    else
        local n = val
        --    ^ hover: (local) n: number
    end
end

---@param uuids number|number[]
local function else_branch_type_narrow_table(uuids)
    if type(uuids) == "number" then
        local n = uuids
        --    ^ hover: (local) n: number
    else
        local t = uuids
        --    ^ hover: (local) t: number[]
    end
end

-- ── Narrowing propagates through assignment with sibling branch reassignment ─

---@param x Animal
local function test_sibling_branch_reassignment(x)
    local found = nil
    while x do
        if TypeChecker.IsType(x, "Dog") then
            found = x
            break
        else
            x = x.name
        end
    end
    if found then
        local b = found.breed
        --              ^ hover: (field) breed: string
    end
end

-- ── Enum-aware type() narrowing ─────────────────────────────────────────────
-- Enums are numbers at runtime, so type(x) == "number" should keep enum types.

---@enum TestEnum.Profession
local TestProfession = {
    Blacksmithing = 1,
    Alchemy = 2,
    Mining = 3,
}

---@param profession string|TestEnum.Profession
local function enum_type_guard_number(profession)
    if type(profession) == "number" then
        local p = profession
        --    ^ hover: (local) p: TestEnum.Profession
    else
        local s = profession
        --    ^ hover: (local) s: string
    end
end

---@param profession string|TestEnum.Profession
local function enum_type_guard_string(profession)
    if type(profession) == "string" then
        local s = profession
        --    ^ hover: (local) s: string
    else
        local p = profession
        --    ^ hover: (local) p: TestEnum.Profession
    end
end

-- Early-exit variant: type(x) ~= "number" return should leave enum
---@param profession string|TestEnum.Profession
local function enum_type_guard_early_return(profession)
    if type(profession) ~= "number" then return end
    local p = profession
    --    ^ hover: (local) p: TestEnum.Profession
end

-- Early-exit variant: type(x) ~= "string" return should leave string
---@param profession string|TestEnum.Profession
local function enum_type_guard_early_return_string(profession)
    if type(profession) ~= "string" then return end
    local s = profession
    --    ^ hover: (local) s: string
end

-- Key enums are strings at runtime, so type(x) == "string" should keep key enum types.

---@enum (key) TestKeyEnum.Mode
local _TestMode = { fast = 1, slow = 2, auto = 3 }

---@param val number|TestKeyEnum.Mode
local function key_enum_type_guard(val)
    if type(val) == "string" then
        local s = val
        --    ^ hover: (local) s: TestKeyEnum.Mode
    else
        local n = val
        --    ^ hover: (local) n: number
    end
end

-- Reassignment inside type-narrowed block should use RHS type, not narrowed type
---@param n number
---@return string
local function numToStr(n) return "" end

---@param val string|number
---@return string
local function reassign_in_narrow(val)
    if type(val) == "number" then
        val = numToStr(val)
        return val
        --     ^ hover: (param) val: string
    end
    return val
    --     ^ hover: (param) val: string
end

-- assert(type(x) == "string") should narrow types
---@param x string|number
local function testAssertTypeEq(x)
    assert(type(x) == "string")
    local y = x
    --    ^ hover: (local) y: string
end

-- assert(type(x) ~= "number") should strip the type
---@param x string|number
local function testAssertTypeNeq(x)
    assert(type(x) ~= "number")
    local y = x
    --    ^ hover: (local) y: string
end

-- Early-exit type guard: type(x) == "string" return should leave table
---@param x table|string
local function earlyExitTableString(x)
    if type(x) == "string" then return end
    local y = x
    --    ^ hover: (local) y: table
end

-- Early-exit type guard: type(x) == "string" return should leave class type
---@param x Animal|string
local function earlyExitClassString(x)
    if type(x) == "string" then return end
    local y = x
    --    ^ hover: (local) y: Animal
end

-- Early-exit type guard: type(x) ~= "table" return should keep table
---@param x table|string
local function earlyExitNeqTable(x)
    if type(x) ~= "table" then return end
    local y = x
    --    ^ hover: (local) y: table
end

-- Early-exit type guard: type(x) ~= "table" return should keep class
---@param x Animal|string
local function earlyExitNeqTableClass(x)
    if type(x) ~= "table" then return end
    local y = x
    --    ^ hover: (local) y: Animal
end

-- Early-exit type guard: type(x) == "string" return with array union
---@param x number[]|string
local function earlyExitArrayString(x)
    if type(x) == "string" then return end
    local y = x
    --    ^ hover: (local) y: number[]
end

-- ── Method-style @type-narrows ClassName ────────────────────────────────────

---@class Creature
---@field name string
local Creature = {}

---@class Feline : Creature
---@field indoor boolean

---@class Canine : Creature
---@field breed string
---@field tag string?

---@type-narrows Feline
---@return boolean
function Creature:IsFeline() return false end

---@type-narrows Canine
---@return boolean
function Creature:IsCanine() return false end

-- Then-branch narrowing with method-style @type-narrows
---@param a Creature
local function testMethodThenBranch(a)
    if a:IsFeline() then
        local c = a
        --    ^ hover: (local) c: Feline  def: local
    end
end

-- Early-exit narrowing with method-style @type-narrows
---@param a Creature
local function testMethodEarlyExit(a)
    if not a:IsCanine() then return end
    local d = a
    --    ^ hover: (local) d: Canine  def: local
end

-- ── assert() with @type-narrows ─────────────────────────────────────────────

-- assert(obj:IsFeline()) should narrow via @type-narrows
---@param a Creature
local function testAssertNarrows(a)
    assert(a:IsFeline())
    local c = a
    --    ^ hover: (local) c: Feline  def: local
end

-- assert(a and a:IsFeline()) should narrow away nil AND narrow to Feline
---@param a Creature?
local function testAssertCompound(a)
    assert(a and a:IsFeline())
    local c = a
    --    ^ hover: (local) c: Feline
end

-- assert() with index-based @type-narrows should also work
---@param x Animal
local function testAssertIndexBased(x)
    assert(TypeChecker.IsType(x, "Dog"))
    local d = x
    --    ^ hover: (local) d: Dog
end

-- ── Method hover on type-narrowed receiver ──────────────────────────────────

---@class ScrollBase
---@field _scrollbar number

---@class ScrollChild : ScrollBase
---@field _content number
local ScrollChild = {}

---@private
function ScrollChild:_DoScroll(dir)
    self._scrollbar = dir
end

---@param parent ScrollBase
local function testMethodHoverOnNarrowedType(parent)
    ---@diagnostic disable-next-line: type-mismatch
    if TypeChecker.IsType(parent, "ScrollChild") then
        parent:_DoScroll(1)
        --      ^ hover: (method) function ScrollChild:_DoScroll(dir)  def: local  diag: access-private
    end
end

-- ── Class name fallback for type guard resolution ──────────────────────────
-- When the guard function is accessed via a variable whose type_source doesn't
-- resolve to a table (e.g. assigned from a method call), but the variable name
-- matches a known @class, the guard should still be recognized.

---@param x Animal
local function test_class_name_fallback(x)
    if TypeCheckerAlias.IsType(x, "Dog") then
        local b = x.breed
        --    ^ hover: (local) b: string  def: local
    end
end

-- ── Class-table identifier as classname arg ────────────────────────────────
-- `@type-narrows N M` accepts arg M as a bare identifier naming a known class
-- (the class table itself), not just a string literal. Mirrors patterns like
-- `task:__isa(AltTask)` where the second arg is the class table.

---@generic T, C
---@param self T
---@param class C
---@type-narrows 1 2
---@return boolean
---@diagnostic disable-next-line: missing-return
local function isInstanceOf(self, class) end

---@param x Animal
local function test_class_table_arg(x)
    if isInstanceOf(x, Dog) then
        local b = x.breed
        --          ^ hover: (field) breed: string  def: local
    end
    local n = x.name
    --          ^ hover: (field) name: string  def: local
end

---@param x Animal
local function test_class_table_arg_early_exit(x)
    if not isInstanceOf(x, Dog) then return end
    local b = x.breed
    --          ^ hover: (field) breed: string  def: local
end

-- For-in loop variable narrows on class-table arg guard.

---@return fun(): number, Animal
---@diagnostic disable-next-line: missing-return
local function animals() end

local function test_forin_class_table_arg()
    for _, a in animals() do
        if isInstanceOf(a, Dog) then
            local b = a.breed
            --          ^ hover: (field) breed: string  def: local
        end
    end
end

-- Method-style narrowing with a class-table arg. Per the docs, method-style
-- type guards use `@type-narrows 0 N` where 0 means the receiver. Combined
-- with the class-table identifier support, `x:isInstanceOf(Dog)` narrows x.

---@class AnimalKind
local AnimalKind = {}

---@generic C
---@param self self
---@param class C
---@type-narrows 0 1
---@return boolean
---@diagnostic disable-next-line: missing-return
function AnimalKind.isInstanceOf(self, class) end

---@param k AnimalKind
local function test_method_style_class_arg(k)
    if k:isInstanceOf(Dog) then
        local x = k
        --    ^ hover: (local) x: Dog
    end
end

-- For-in loop variable + method-style class-table guard.

---@return fun(): number, AnimalKind
---@diagnostic disable-next-line: missing-return
local function kinds() end

local function test_forin_method_style_class_arg()
    for _, k in kinds() do
        if k:isInstanceOf(Dog) then
            local x = k
            --    ^ hover: (local) x: Dog
        end
    end
end

-- ── Field-chain receivers and arguments ─────────────────────────────────────
-- A guard called on a field (`self.pet:IsCanine()`) narrows that field, not the
-- variable it's read through: `self` keeps its own fields.

---@class Kennel
---@field pet Creature
---@field animal Animal
---@field kind AnimalKind
---@field label string
---@field stray Creature?
local Kennel = {}

---@class Shelter
---@field kennel Kennel
local Shelter = {}

function Kennel:testFieldReceiver()
    if self.pet:IsCanine() then
        local b = self.pet.breed
        --                 ^ hover: (field) breed: string  def: local
        local p = self.pet
        --    ^ hover: (local) p: Canine
        local l = self.label
        --    ^ hover: (local) l: string
    end
    local outside = self.pet.breed
    --                       ^ diag: undefined-field
end

function Kennel:testFieldReceiverEarlyExit()
    if not self.pet:IsCanine() then return end
    local p = self.pet
    --    ^ hover: (local) p: Canine
end

function Kennel:testFieldReceiverAssert()
    assert(self.pet:IsFeline())
    local i = self.pet.indoor
    --                 ^ hover: (field) indoor: boolean
end

function Shelter:testDeepFieldReceiver()
    if self.kennel.pet:IsFeline() then
        local p = self.kennel.pet
        --    ^ hover: (local) p: Feline
    end
end

-- A guard on a field of the narrowed field reads through the narrowing.
function Kennel:testNestedGuardThroughNarrowedField()
    if self.pet:IsCanine() then
        if self.pet.tag then
            local t = self.pet.tag
            --    ^ hover: (local) t: string
        end
    end
end

-- An optional field: the call only runs when it holds the table.
function Kennel:testOptionalFieldReceiver()
    if self.stray and self.stray:IsCanine() then
        local s = self.stray
        --    ^ hover: (local) s: Canine
    end
    if self.stray:IsFeline() then
        local i = self.stray.indoor
        --                   ^ hover: (field) indoor: boolean
        local s = self.stray
        --    ^ hover: (local) s: Feline
    end
end

-- Index-based form: the receiver (`0`) and an argument can be field chains too.
function Kennel:testFieldReceiverIndexBased()
    if self.kind:isInstanceOf(Dog) then
        local k = self.kind
        --    ^ hover: (local) k: Dog
    end
end

function Kennel:testFieldArgument()
    if TypeChecker.IsType(self.animal, "Dog") then
        local a = self.animal
        --    ^ hover: (local) a: Dog
    end
end

-- A dot call passes `self` as the first argument, which is what's narrowed; in
-- the index-based form the other positions count from a colon call's.
function Kennel:testDotCallReceiver()
    if Creature.IsCanine(self.pet) then
        local p = self.pet
        --    ^ hover: (local) p: Canine
    end
    if AnimalKind.isInstanceOf(self.kind, Dog) then
        local k = self.kind
        --    ^ hover: (local) k: Dog
    end
end

-- A receiver read through a call result is no variable: the local `pet` only
-- shares the field's name.
---@return Kennel
local function getKennel() return Kennel end

---@param pet Creature
local function testCallResultReceiver(pet)
    if getKennel().pet:IsCanine() then
        local p = pet
        --    ^ hover: (local) p: Creature
    end
end

-- An element read through a dynamic index names no fixed field, and the table
-- holding it isn't what the guard tested.
---@param pets Creature[]
---@param i integer
local function testDynamicIndexReceiver(pets, i)
    if pets[i]:IsCanine() then
        local all = pets
        --    ^ hover: (local) all: Creature[]
    end
end

-- ── Later operands of the same condition ─────────────────────────────────────

---@param x Animal
local function testLaterOperand(x)
    local b = TypeChecker.IsType(x, "Dog") and x.breed
    --                                           ^ hover: (field) breed: string  comp: breed, name
    local after = x
    --    ^ hover: (local) after: Animal
end

-- A table assigned anew: the first one's elements are unknown, the second's aren't.
local function testReassignedTable(unknown)
    local kennels = {}
    kennels[unknown.key] = unknown.kennel
    local function read(key)
        return kennels[key].size
        --                  ^ hover: (field) size: number
    end
    kennels = {}
    kennels.a = { size = 1 }
    kennels[unknown.key] = { size = 1 }
    return read
end

-- A guard whose method resolves only through its receiver's type (two classes
-- declare one of that name).

---@class Machine
local Machine = {}
---@param kind string
---@type-narrows 0 1
---@return boolean
function Machine:IsA(kind) return self ~= kind end

---@class Vessel : Machine
---@field crew number
---@class Rocket : Vessel
---@field stages number
---@class Crane : Machine
---@field reach number

---@class Plant
local Plant = {}
---@param kind string
---@type-narrows 0 1
---@return boolean
function Plant:IsA(kind) return self ~= kind end

-- A guarded read in a branch isn't a write: a later guard still narrows.
---@param machine Vessel | Crane
---@param other { name: string? }
local function testGuardAfterBranch(machine, other)
    if other.name then
        local a = machine:IsA("Rocket") and machine.stages
    end
    if machine:IsA("Rocket") then
        local b = machine.stages
        --    ^ hover: (local) b: number
    end
end

-- However many guarded reads come first.
---@param machine Machine
local function testManyGuards(machine)
    local a0 = machine:IsA("Rocket") and machine.stages
    local a1 = machine:IsA("Rocket") and machine.stages
    local a2 = machine:IsA("Rocket") and machine.stages
    local a3 = machine:IsA("Rocket") and machine.stages
    local a4 = machine:IsA("Rocket") and machine.stages
    local a5 = machine:IsA("Rocket") and machine.stages
    local a6 = machine:IsA("Rocket") and machine.stages
    local a7 = machine:IsA("Rocket") and machine.stages
    local a8 = machine:IsA("Rocket") and machine.stages
    local a9 = machine:IsA("Rocket") and machine.stages
    local a10 = machine:IsA("Rocket") and machine.stages
    local a11 = machine:IsA("Rocket") and machine.stages
    local a12 = machine:IsA("Rocket") and machine.stages
    local a13 = machine:IsA("Rocket") and machine.stages
    local a14 = machine:IsA("Rocket") and machine.stages
    local a15 = machine:IsA("Rocket") and machine.stages
    local long = machine:IsA("Rocket") and machine.stages and machine.stages ~= 1 and machine.stages ~= 2
        and machine.stages ~= 3 and machine.stages ~= 4 and machine.stages ~= 5 and machine.stages ~= 6
    if machine:IsA("Rocket") then
        local b = machine.stages
        --    ^ hover: (local) b: number
    end
end

-- Nested guards: the inner one's method is found on the class the outer one proved.
---@param machine Machine
local function testNestedGuards(machine)
    if machine:IsA("Vessel") then
        if machine:IsA("Rocket") then
            local b = machine.stages
            --    ^ hover: (local) b: number
        end
    end
    if machine:IsA("Rocket") then
        if machine:IsA("Vessel") then
            local b = machine.stages
            --    ^ hover: (local) b: number
        end
    end
end
