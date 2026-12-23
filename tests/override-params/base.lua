-- Parents of the classes in `child.lua`: an override's unannotated parameters take
-- the types these methods declare.
local _, ns = ...

---@class OvpRow
---@field id number
ns.Row = {}

---@class OvpBase
---@accessor __protected protected
---@field onHide fun(self: OvpBase, reason: string)
---@field onShow? fun(self: OvpBase, reason: string)
local Base = {}
ns.Base = Base

---@param width number
---@param name? string
---@param ... boolean
function Base:SetWidth(width, name, ...) end

---@param row OvpRow
function Base:OnClick(row, button) end

---@param frame OvpRow
---@param parent OvpRow
function Base:__init(frame, parent) end

---@param value number
function Base.Static(value) end

function Base:Inferred(value) return value + 1 end

---@param callback fun(row: OvpRow, index: number)
function Base:Each(callback) end

---@param kind "a" | "b"
---@param data table<string, OvpRow>
function Base:Kind(kind, data) end

---@generic T: OvpRow
---@param item T
---@param list T[]
---@return T
function Base:Pick(item, list) return item end

-- Every overload takes the types the parameters declare, one leaving out `unit`.
---@param size number
---@param unit string
---@overload fun(size: number)
function Base:Resize(size, unit) end

-- An overload takes another type for `anchor`.
---@param anchor OvpRow
---@param x number
---@overload fun(anchor: number)
function Base:Anchor(anchor, x) end

---@class OvpPool<T>
local Pool = {}
ns.Pool = Pool

---@param obj T
---@param all T[]
function Pool:Release(obj, all) end

-- The overload takes any value, any table and any string.
---@param key string
---@param list number[]
---@param side "left" | "right"
---@param size number
---@overload fun(self: OvpBase, key: any, list: table, side: string, size: number)
function Base:Loose(key, list, side, size) end

---@param done fun(ok: boolean)
---@param force boolean
---@param row OvpRow
function Base:Run(done, force, row) end

---@alias OvpLimit number | nil

---@param value any
---@param limit OvpLimit
function Base:Clamp(value, limit) end

---@class OvpHook<F>
local Hook = {}
ns.Hook = Hook
---@param ... params<F>
function Hook:Call(...) end

-- Its methods are defined in `child.lua`.
---@class OvpSplit: OvpBase
ns.Split = {}
