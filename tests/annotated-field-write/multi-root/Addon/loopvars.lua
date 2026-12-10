-- No class or global comes of another file's loop variables (`Vendor/registry.lua`).
local typed = nil ---@type db
-- ^ diag: undefined-doc-name
local counter = LoopCounter
--              ^ diag: undefined-global
return typed, counter
