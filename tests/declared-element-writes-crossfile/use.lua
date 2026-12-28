---@diagnostic disable: unused-local, unused-function
-- Writes into tables another file declares `table<K, V>` or `V[]`.
local _, ns = ...

SharedStore.map.x = 1
SharedStore.map.x = "s"
--                  ^ diag: field-type-mismatch
SharedStore.map[1] = 1
--              ^ diag: field-type-mismatch
SharedStore.list[#SharedStore.list + 1] = "s"
SharedStore.list[#SharedStore.list + 1] = 5
--                                        ^ diag: field-type-mismatch
table.insert(SharedStore.list, "s")
table.insert(SharedStore.map, 1)
--           ^ diag: type-mismatch

ns.byName.x = 1
ns.byName.x = "s"
--            ^ diag: field-type-mismatch
ns.byName[1] = 1
--        ^ diag: field-type-mismatch
-- Typed only by what's written into it.
ns.seen.b = "s"
ns.seen[1] = "s"

SharedByName.x = 1
SharedByName.x = "s"
--               ^ diag: field-type-mismatch
SharedByName[1] = 1
--           ^ diag: field-type-mismatch

local made = SharedMakeMap()
made.x = 1
made.x = "s"
--       ^ diag: field-type-mismatch

---@param store SharedStore
---@param key string
local function fill(store, key)
    store.map[key] = 1
    store.map[key] = "s"
    --               ^ diag: field-type-mismatch
end

-- A class of another file whose parent is `table`.
SharedConfigure({ width = 1 })
SharedConfigure({})
--              ^ diag: type-mismatch
