---@diagnostic disable: missing-return, unused-local
-- A module-private-table field holding a manager whose generic comes from a
-- builder-built state, read into a local in a function above the setup: the
-- local doesn't keep the base binding an early pass gave the field read.

local private = {
    manager = nil,
}

local STATE_SCHEMA = HarvestSchema.Create("LocalReadState")
    :AddBool("flag")
    :Commit()

-- `flag` is a field of the built state, so the expression reports nothing here
-- (the harness fails on any diagnostic left unasserted).
function private.Use()
    local m = private.manager
    m:SetFromExpr("x", [[flag and rand() > 0]])
end

function private.Setup()
    local state = STATE_SCHEMA:CreateState()
    --    ^ hover: (local) state: LocalReadState
    private.manager = HarvestMgr.Create(state)
end

---@class LocalReadState : HarvestBase

-- The args read the same through the field, the local and a chained call.
local chained = {
    manager = nil,
}

function chained.Use()
    local m = chained.manager
    --    ^ hover: (local) m: HarvestMgr<ChainedReadState>
    m:SetFromExpr("x", [[flag and rand() > 0]])
    --                    ^ hover: (field) flag: boolean
    m:SetFromExpr("x", [[nope]])
    --                    ^ diag: undefined-field
    chained.manager:SetFromExpr("x", [[nope]])
    --       ^ hover: (field) manager: HarvestMgr<ChainedReadState>
    --                                  ^ diag: undefined-field
end

function chained.Setup()
    local state = HarvestSchema.Create("ChainedReadState"):AddBool("flag"):Commit():CreateState()
    chained.manager = HarvestMgr.Create(state):Suppress("a")
end

---@class ChainedReadState : HarvestBase

-- What a field of the object reads is typed by its args too, however far the
-- local is from the call.
---@class BoxInner<T>
---@field value T

---@class LocalReadBox<T>
---@field value T
---@field inner BoxInner<T>
local Box = {}

---@generic T: HarvestBase
---@param state T
---@return LocalReadBox<T>
function Box.Create(state) end

local boxed = {
    box = nil,
}

function boxed.Use()
    local v = boxed.box.value
    --    ^ hover: (local) v: BoxedReadState
    local a = v.flag
    --    ^ hover: (local) a: boolean
    local copy = v
    local b = copy.flag
    --    ^ hover: (local) b: boolean
    local inner = boxed.box.inner
    --    ^ hover: (local) inner: BoxInner<BoxedReadState>
    local iv = inner.value
    local c = iv.flag
    --    ^ hover: (local) c: boolean
end

function boxed.Setup()
    local state = HarvestSchema.Create("BoxedReadState"):AddBool("flag"):Commit():CreateState()
    boxed.box = Box.Create(state)
end

---@class BoxedReadState : HarvestBase
