-- An override's parameters without a `@param` take the type the overridden method
-- declares for the parameter of the same name at the same position (`base.lua`).
---@diagnostic disable: unused-local
local _, ns = ...

-- Drops `name`, which its own subclass takes from the class above.
---@class OvpMiddle: OvpBase
local Middle = {}
function Middle:SetWidth(width)
    local w = width
    --        ^ hover: (param) width: number
end
function Middle:OnClick(row, button)
    local r, b = row, button
    --           ^ hover: (param) row: OvpRow
    --                ^ hover: (param) button: ?
end

---@class OvpChild: OvpMiddle
local Child = {}
ns.Child = Child

function Child:SetWidth(width, name, ...)
    --         ^ hover: (method) function OvpChild:SetWidth(width: number, name?: string, ...: boolean)
    local w, n = width, name
    --           ^ hover: (param) width: number
    --                  ^ hover: (param) name: string?
end

-- Through an accessor, the child's own `@param` winning for the one it has.
---@param button string
function Child.__protected:OnClick(row, button)
    local id, b = row.id, button
    --            ^ hover: (param) row: OvpRow
    --                ^ hover: (field) id: number
    --                    ^ hover: (param) button: string
end

-- A constructor taking parameters of its own: only `parent`, which is the parent's.
function Child:__init(name, parent, extra)
    --         ^ hover: (method) function OvpChild:__init(name, parent: OvpRow, extra)
end

function Child.Static(value)
    local v = value
    --        ^ hover: (param) value: number
end

-- The parent's body gives `value` a type, no `@param` does.
function Child:Inferred(value)
    local v = value
    --        ^ hover: (param) value: ?
end

function Child:Each(callback)
    callback(ns.Row, "x")
    --                ^ diag: type-mismatch
end

function Child:Kind(kind, data)
    --         ^ hover: (method) function OvpChild:Kind(kind: "a" | "b", data: table<string, OvpRow>)
    if kind == "a" then
        local id = data.x.id
        --                ^ hover: (field) id: number
    end
end

-- The `@generic` the types name comes with them.
function Child:Pick(item, list)
    --         ^ hover: (method) function OvpChild:Pick(item: T, list: T[])\n-> T
    return item
end

function Child:Resize(size, unit)
    --         ^ hover: (method) function OvpChild:Resize(size: number, unit?: string)
end

function Child:Anchor(anchor, x)
    --         ^ hover: (method) function OvpChild:Anchor(anchor, x?: number)
end

-- Declared by a `@field` of the parent's.
function Child:onHide(reason)
    local r = reason
    --        ^ hover: (param) reason: string
end
function Child:onShow(reason)
    local r = reason
    --        ^ hover: (param) reason: string
end

---@class OvpOther: OvpBase
---@field onHide fun(self: OvpOther, reason: number)
local Other = {}
ns.Other = Other

-- A leading `_` marks a parameter unused; one given a default takes nil besides.
function Other:SetWidth(_width, name)
    --         ^ hover: (method) function OvpOther:SetWidth(_width: number, name?: string)
end
function Other:OnClick(row)
    --         ^ hover: (method) function OvpOther:OnClick(row?: OvpRow)
    local r = row or ns.Row
end
function Other:Resize(size)
    --         ^ hover: (method) function OvpOther:Resize(size?: number)
    if not size then size = 5 end
end
-- Nothing says an override's check for nil is redundant.
function Other:Kind(kind, data)
    if data then
        local d = data
        --        ^ hover: (param) data: table<string, OvpRow>
    end
end

-- Defined with `.`, `self` spelled out.
function Other.Each(self, callback)
    local c = callback
    --        ^ hover: (param) function callback(row: OvpRow, index: number)
end

-- Another name, and another position.
function Other:__init(parent, frame)
    --         ^ hover: (method) function OvpOther:__init(parent, frame)
end
function Other.Static(self, value)
    --           ^ hover: (field) function OvpOther.Static(self, value)
end

-- The class declares the method itself.
function Other:onHide(reason)
    local r = reason
    --        ^ hover: (param) reason: ?
end

-- An `@overload` is a signature of its own.
---@overload fun(anchor: string)
function Other:Anchor(anchor, x)
    local a = x
    --        ^ hover: (param) x: ?
end

-- A table the class holds is no class of the family.
Other.Handlers = {}
function Other.Handlers:SetWidth(width)
    local w = width
    --        ^ hover: (param) width: ?
end

-- Type parameters as the inheritance binds them.
---@class OvpRowPool: OvpPool<OvpRow>
local RowPool = {}
ns.RowPool = RowPool
function RowPool:Release(obj, all)
    --           ^ hover: (method) function OvpRowPool:Release(obj: OvpRow, all: OvpRow[])
end

---@class OvpSubPool<K>: OvpPool<K>
local SubPool = {}
ns.SubPool = SubPool
function SubPool:Release(obj, all)
    --           ^ hover: (method) function OvpSubPool:Release(obj: K, all: K[])
end

---@class OvpSubSubPool: OvpSubPool<OvpRow | string>
local SubSubPool = {}
function SubSubPool:Release(obj, all)
    --              ^ hover: (method) function OvpSubSubPool:Release(obj: OvpRow | string, all: (OvpRow | string)[])
end

-- Nothing binds the parent's.
---@class OvpRawPool: OvpPool
local RawPool = {}
function RawPool:Release(obj, all)
    --           ^ hover: (method) function OvpRawPool:Release(obj, all)
end

-- A parent and child of one file, the parent's method below the child's.
---@class OvpLateBase
local LateBase = {}
---@class OvpLateChild: OvpLateBase
local LateChild = {}
function LateChild:Move(x)
    local a = x
    --        ^ hover: (param) x: number
end
---@param x number
function LateBase:Move(x) end

-- A table indexed by itself, through the class it names a parent.
---@class OvpLoopA: OvpLoopB
-- ^ diag: circle-doc-class
local LoopA = {}
---@class OvpLoopB: OvpLoopA
-- ^ diag: circle-doc-class
local LoopB = {}
---@param x number
function LoopB:Turn(x) end
function LoopA:Turn(x)
    local a = x
    --        ^ hover: (param) x: number
end

-- An overload that takes more than the declared type leaves the parameter untyped.
function Other:Loose(key, list, side, size)
    --         ^ hover: (method) function OvpOther:Loose(key, list, side, size: number)
end

-- What the body tests before using it may be nil; testing a boolean says nothing.
function Other:Run(done, force, row)
    --         ^ hover: (method) function OvpOther:Run(done?: fun(ok: boolean), force: boolean, row?: OvpRow)
    if force or ns.debug then done = nil end
    if done then done(true) end
    local id = row and row.id
end
-- What it asserts may not.
function Child:Run(done, force, row)
    --         ^ hover: (method) function OvpChild:Run(done?: fun(ok: boolean), force?: boolean, row: OvpRow)
    assert(row and row.id) ---@diagnostic disable-line: undefined-global
    assert(not done or force ~= nil) ---@diagnostic disable-line: undefined-global
end
-- The `x and x or default` idiom, a default for a boolean, and types that hold nil.
---@class OvpDefaults: OvpBase
local Defaults = {}
ns.Defaults = Defaults
function Defaults:Resize(size, unit)
    --            ^ hover: (method) function OvpDefaults:Resize(size?: number, unit?: string)
    size = size and size or 10
end
function Defaults:Run(done, force)
    --            ^ hover: (method) function OvpDefaults:Run(done: fun(ok: boolean), force?: boolean)
    force = force == nil and true or force
end
function Defaults:Clamp(value, limit)
    value, limit = value or 5, limit or 10
end

-- Defined twice, neither being the class's own declaration.
if ns.isRetail then
    function Defaults:SetWidth(width)
        local w = width
        --        ^ hover: (param) width: number
    end
else
    function Defaults:SetWidth(width)
        local w = width
        --        ^ hover: (param) width: number
    end
end

-- Assigned as a value.
Defaults.Each = function(self, callback)
    local c = callback
    --        ^ hover: (param) function callback(row: OvpRow, index: number)
end

-- Through a local holding a class of another file.
local Split = ns.Split
function Split:SetWidth(width)
    local w = width
    --        ^ hover: (param) width: number
end

---@class OvpSubHook<F>: OvpHook<F>
local SubHook = {}
ns.SubHook = SubHook
function SubHook:Call(...) end
