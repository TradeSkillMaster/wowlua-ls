local A = AliasAddon

---@param s string
---@return number
A.Length = function(s)
    return #s
end

---@param n number
---@return number
local function double(n)
    return n * 2
end
A.Double = double

-- Not a function: its type is what the file writes.
A.limit = 10

-- The file reads what another defines on the table through its own alias.
A.Repeat("x", "y")
--            ^ diag: type-mismatch
