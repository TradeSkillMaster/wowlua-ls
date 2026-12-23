---@diagnostic disable: unused-vararg, create-global

---@class KvRow
---@field itemString string
---@field quantity number
---@field note? string
---@field tags string[]

---@class KvIterator<F>
---@overload fun(): returns<F>
local KvIterator = {}

---@return self
function KvIterator:Reverse() return self end

---@class KvQuery<T>
KvQuery = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function KvQuery:GetMany(...) return ... end
--               ^ hover: (method) function KvQuery:GetMany(...: K)\n  -> ...T[K]

---@generic K: keyof T
---@param n number
---@param ... K
---@return number count
---@return ...T[K]
function KvQuery:GetLimited(n, ...) return n, ... end

---@generic K: keyof T
---@param ... K
---@return fun(): number, ...T[K]
function KvQuery:Iterator(...) return function() return 1, ... end end

---@generic K: keyof T
---@param ... K
---@return KvIterator<fun(): number, ...T[K]>
function KvQuery:ObjectIterator(...) return KvIterator end

---@generic T, K: keyof T
---@param obj T
---@param ... K
---@return ...T[K]
function KvPick(obj, ...) return obj, ... end

-- An unannotated function passing them on.
---@param query KvQuery<KvRow>
function KvFirst(query)
	return query:GetMany("itemString", "quantity")
end

-- `T[K] ...` is `...T[K]`.

---@generic K: keyof T
---@param ... K
---@return T[K] ...
function KvQuery:Trailing(...) return ... end

---@generic K: keyof T
---@param ... K
---@return number, T[K] ...
function KvQuery:TrailingInList(...) return 1, ... end

---@generic K: keyof T
---@param ... K
---@return fun(): number, T[K] ...
function KvQuery:TrailingInFunction(...) return function() return 1, ... end end

-- One value per key in one of the cases.
---@generic K: keyof T
---@param ... K
---@return (true, ...T[K]) | (false, string)
function KvQuery:TryGet(...) return true, ... end

---@param query KvQuery<KvRow>
function KvTryBoth(query)
	return query:TryGet("quantity", "itemString")
end

-- One list per key.
---@generic K: keyof T
---@param ... K
---@return ...T[K][]
function KvQuery:GetLists(...) return ... end

-- Passing on keys of its own: how many values it returns isn't known.
---@param query KvQuery<KvRow>
function KvForward(query, ...)
	return query:GetMany("quantity", ...)
end

-- Fields only code writes.
---@class KvHolder
KvHolder = {}
function KvHolder:Init()
	self.size = 5
	self.label = "x"
	self.list = { "x" }
end

function KvMakeOptions() return { width = 5, title = "x" } end
