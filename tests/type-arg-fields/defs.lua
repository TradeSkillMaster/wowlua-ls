---@diagnostic disable: create-global, unused-local, missing-return, unused-vararg
-- Generic classes and row types the files beside this one compare.

---@class TafQuery<T>
TafQuery = {}

---@param name string
---@builds-field 1 string
---@return self<T & built>
function TafQuery:AddString(name) end

---@param name string
---@builds-field 1 number
---@return self<T & built>
function TafQuery:AddNumber(name) end

---@generic K: keyof T
---@param key K
---@return self
function TafQuery:OrderBy(key) end

---@class TafItem
---@field item string

---@class TafBagRow : TafItem
---@field bags number

---@return TafQuery<TafItem>
function TafNewQuery() end

---@param query TafQuery<TafBagRow>
function TafShow(query) end

---@class TafView
TafView = {}

function TafView:Load()
    self.good = TafNewQuery():AddNumber("bags")
    self.bad = TafNewQuery():AddNumber("bagz")
    self.wrong = TafNewQuery():AddString("bags")
end
