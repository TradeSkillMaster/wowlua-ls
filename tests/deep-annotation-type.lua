-- Annotation types nested past `MAX_TYPE_DEPTH` (64 levels) read as `any`
-- from that depth down, and `malformed-annotation` reports the annotation.

---@type fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: number)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))
local deepFun
-- ^ diag: malformed-annotation

---@alias DeepTable table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, number>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>
---@type DeepTable
local deepTable
-- ^ diag: malformed-annotation

---@param p {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: {a: number}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}
local function takesDeepShape(p) return p end
-- ^ diag: malformed-annotation

---@return number??????????????????????????????????????????????????????????????????
local function returnsDeepOptional() return nil end
-- ^ diag: malformed-annotation

-- Within the limit: no report.
---@type fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: fun(a: number))))))))))))))))))))))))))))))))))))))))
local nestedFun

---@type table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, table<string, number>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>
local nestedTable

return { deepFun, deepTable, takesDeepShape, returnsDeepOptional, nestedFun, nestedTable }
