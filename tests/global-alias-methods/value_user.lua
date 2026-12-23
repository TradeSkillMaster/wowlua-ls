local FW = AliasFrameworkGlobal
function FW:Extra() return self:Set("a") end
--                                  ^ diag: type-mismatch
local Shared = AliasSharedToo
function Shared:More() self:Set("a") end
--                              ^ diag: type-mismatch

AliasFrameworkGlobal:Set("x")
--                   ^ hover: (method) function AliasFramework:Set(n: number)\n  -> string  def: external
--                       ^ diag: type-mismatch
AliasSharedToo:Set("x")
--                 ^ diag: type-mismatch
AliasSharedToo:More()
