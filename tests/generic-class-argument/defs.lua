---@diagnostic disable: missing-return, create-global, unused-vararg

---@class GcaPriceRow
---@field itemString string
---@field price number

---@class GcaBagRow
---@field itemString string
---@field quantity number

---@class GcaVendorRow
---@field vendor string

---@class GcaTable<T>
---@field newest T
GcaTable = {}

---@class GcaMap<K, V>
GcaMap = {}

---@return V
function GcaMap:Any() end

-- A map class, whose instantiations have the key and value types too.
---@class GcaDict<K, V> : table<K, V>

---@class GcaPriceTable : GcaTable<GcaPriceRow>
---@class GcaSubPriceTable : GcaPriceTable
---@class GcaSwapped<A, B> : GcaMap<B, A>

---@alias GcaRows<R> GcaTable<R>

---@generic U
---@param tbl GcaTable<U>
---@return U
function GcaFirst(tbl) end

---@generic V
---@param map GcaMap<any, V>
---@return V
function GcaAnyValue(map) end

---@class GcaQuery<T>
GcaQuery = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function GcaQuery:GetFirstResult(...) end

---@generic U
---@param other GcaTable<U>
---@param field string
---@return self<T & U>
function GcaQuery:InnerJoin(other, field) end

---@class GcaHolder
---@field prices GcaTable<GcaPriceRow>
---@field maybe? GcaTable<GcaPriceRow>
GcaHolder = {}

-- `user.lua` opens this class again.
---@class GcaReopened : GcaTable<GcaPriceRow>
GcaReopened = {}
