local AliasAddon = _G.AliasAddon

--- Repeats a string.
---@param s string
---@param count number
---@return string
function AliasAddon.Repeat(s, count)
    return s:rep(count)
end

---@param key string
---@return number
function AliasAddon:Lookup(key)
    return #key
end

---@deprecated
function AliasAddon.Old() end

---@secret-guard v is-secret
function AliasAddon.IsSecret(v)
    return issecretvalue(v)
end
