---@diagnostic disable: unused-local, unused-function
-- The class is another file's: this file's writes leave its declaration standing too.

---@param t OffShared
local function Set(t)
    t.assigned = function(a) return "x" end
    function t.defined() end
    t.assigned(1)
    t.defined()
end
Set({})

---@param t OffShared
local function Read(t)
    local f = t.assigned
    --    ^ hover: (local) f: (fun(a: number): string)?
    t.defined()
    -- ^ diag: need-check-nil
end

---@param t OffSharedChild
local function SetChild(t)
    t.assigned = function(a) return "x" end
    function t.defined() end
    t.defined()
end
SetChild({})

-- Functions defined on the global a class is declared on are the class's own, though
-- another file declares it.
function OffGlobal.Init(self)
    OffGlobal.OnLoad()
    self:method()
end
function OffGlobal.OnLoad() end
local Alias = OffGlobal
function Alias:method() end
