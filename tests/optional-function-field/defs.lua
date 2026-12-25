---@class OffShared
---@field assigned? fun(a: number): string
---@field defined? fun()

---@class OffSharedChild : OffShared

---@class OffGlobal
---@field OnLoad? fun()
---@field method? fun(self: OffGlobal)
OffGlobal = {}
