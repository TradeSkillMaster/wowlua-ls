---@diagnostic disable: unused-local, unused-function, create-global, shadowed-local
-- A function written to a field declared as one that may be unset is a value of the
-- field, as any other write is: the declaration stands.

---@class OffWidget
---@field num? number
---@field func? fun(a: number): string
---@field late fun()!
---@field either string|fun()|nil

---@param t OffWidget
local function SetAssigned(t)
    t.num = 123
    t.func = function(a) return "x" end
    t.late = function() end
    t.either = function() end
    t.func(1)
    local f = t.func
    --    ^ hover: (local) function f(a: number)\n  -> string
end
SetAssigned({})
SetAssigned({ num = 1 })

---@class OffDefined
---@field func? fun(a: number): string
---@field late fun()!

---@param t OffDefined
local function SetDefined(t)
    function t.func(a) return "x" end
    function t.late() end
    -- The function just defined is there.
    t.func(1)
end
SetDefined({})

---@param t OffDefined
local function Read(t)
    local f = t.func
    --    ^ hover: (local) f: (fun(a: number): string)?
    t.func(1)
    -- ^ diag: need-check-nil
    t.late()
end

-- A method definition, and a clear right after a write (which nothing read).
---@class OffCleared
---@field func? fun()
---@field method? fun(self: OffCleared)

---@param t OffCleared
local function SetCleared(t)
    t.func = function() end
    t.func = nil
    -- ^ diag: duplicate-set-field
    function t:method() end
    t:method()
end
SetCleared({})

-- A method call reads the last value written before it.
---@param t OffCleared
local function CallAssigned(t)
    t:method()
    -- ^ diag: need-check-nil
    t.method = function() end
    t:method()
    t.method = nil
    t:method()
    -- ^ diag: need-check-nil
end

---@param t OffCleared
---@param handler? fun(self: OffCleared)
local function CallMaybe(t, handler)
    t.method = handler
    t:method()
    -- ^ diag: need-check-nil
end

-- Inherited from the class declaring it.
---@class OffChild : OffDefined

---@param t OffChild
local function SetChild(t)
    t.func = function(a) return "x" end
    function t.late() end
end
SetChild({})

-- The class's own functions are there to call, but a literal may still leave them out.
---@class OffOwn
---@field func? fun(a: number): string
---@field late fun()!
local Own = {}
function Own.func(a) return "x" end
Own.late = function() end

---@param t OffOwn
local function TakeOwn(t)
    t.func(1)
end
TakeOwn({})
TakeOwn({ late = function() end })

-- A field declared as always set is still required.
---@class OffRequired
---@field func fun()

---@param t OffRequired
local function SetRequired(t)
    t.func = function() end
end
SetRequired({})
--          ^ diag: missing-fields

-- A function is checked against the declaration like any value.
---@class OffChecked
---@field num? number

---@param t OffChecked
local function SetWrong(t)
    t.num = function() end
    --      ^ diag: field-type-mismatch
end
SetWrong({})

-- A function the class defines for a field its parent declares optional.
---@class OffBase
---@field cb? fun(a: number): string
---@class OffKid : OffBase
local Kid = {}
function Kid.cb(a) return "x" end

---@param t OffKid
local function TakeKid(t)
    t.cb(1)
end
TakeKid({})

-- One the class declares itself is required, whatever its parent says.
---@class OffStrictKid : OffBase
---@field cb fun(a: number): string

---@param t OffStrictKid
local function TakeStrictKid(t) end
TakeStrictKid({})
--            ^ diag: missing-fields

-- Defined through a field holding an instance: other instances keep the declaration.
---@class OffHolder
---@field child OffBase

---@param h OffHolder
---@param other OffBase
local function SetNested(h, other)
    function h.child.cb(a) return "x" end
    h.child.cb(1)
    other.cb(1)
    -- ^ diag: need-check-nil
end

-- A bare `function` says nothing of the signature, which the function written gives.
---@class OffBare
---@field OnClick? function

---@param t OffBare
local function SetBare(t)
    t.OnClick = function(a, b) return 5 end
    local n = t.OnClick(1, 2)
    --    ^ hover: (local) n: number
    function t:OnClick(a) return "s" end
    local s = t:OnClick(1)
    --    ^ hover: (local) s: string
end

---@param t OffBare
local function ReadBare(t)
    local f = t.OnClick
    --    ^ hover: (local) f: function?
end

-- Every path must leave a function.
---@param t OffCleared
local function Branches(t, x, u)
    if x then t.method = function() end else t.method = u.foo end
    t:method()
    -- ^ diag: need-check-nil
    if x then t.method = function() end else t.method = function() end end
    t:method()
end

-- A method defined on an object typed only once its constructor is resolved.
---@class OffPool
---@field run? fun(self: OffPool)
local Pool = {}
Pool.__index = Pool
---@return OffPool
function Pool.New()
    local self = setmetatable({}, Pool)
    function self:run() end
    self:run()
    return self
end
---@param t OffPool?
function Pool.Use(t)
    if not t then return end
    function t:run() end
    t:run()
end

-- The function is still what the editor shows for the field.
---@class OffModule
---@field OnFire? fun(self: OffModule, n: number)
---@type OffModule
local Module = {}
---Fires the thing.
function Module:OnFire(n) end
--              ^ hover: (method) function OffModule:OnFire(n: number)
function Module:Run()
    if self.OnFire then
        self:OnFire(1)
        --   ^ hover: (method) function OffModule:OnFire(n: number)  def: local
        --          ^ sig: fun(n: number)
    end
end
Module:OnFire(2)
--       ^ comp: OnFire
