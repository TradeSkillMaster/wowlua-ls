---@diagnostic disable: unused-vararg, create-global, missing-return, unused-local

---@class UiaIter<F>
---@overload fun(): returns<F>
local UiaIter = {}

---@class UiaBox<V>
local UiaBox = {}

---@return V
function UiaBox:Get() end

---@class UiaRow
---@field name string

---@class UiaQuery<T>
UiaQuery = {}

---@return self
function UiaQuery:Where() return self end

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function UiaQuery:First(...) end

---@generic K: keyof T
---@param ... K
---@return fun(): number, ...T[K]
function UiaQuery:PlainIterator(...) end

---@generic K: keyof T
---@param ... K
---@return UiaIter<fun(): number, ...T[K]>
function UiaQuery:Iterator(...) end

---@generic K: keyof T
---@param key K
---@return T[K][]
function UiaQuery:List(key) end

---@generic K: keyof T
---@param key K
---@return T[K][][]
function UiaQuery:Lists(key) end

---@generic K: keyof T
---@param key K
---@return fun(): T[K][]
function UiaQuery:ListGetter(key) end

---@generic K: keyof T
---@param key K
---@return table<string, T[K]>
function UiaQuery:Map(key) end

---@generic K: keyof T
---@param key K
---@return table<string, T[K][]>
function UiaQuery:ListMap(key) end

---@generic K: keyof T
---@param key K
---@return { value: T[K], n: number }
function UiaQuery:Shape(key) end

---@generic K: keyof T
---@param key K
---@return UiaBox<T[K]>
function UiaQuery:Boxed(key) end

---@generic K: keyof T
---@param key K
---@return self<T[K]>
function UiaQuery:Only(key) end

---@generic K: keyof T
---@param ... K
---@return (true, ...T[K]) | (false, string)
function UiaQuery:Try(...) end

---@generic K: keyof T
---@param key K
---@return (true, T[K][]) | (false, string)
function UiaQuery:TryList(key) end

---@generic K: keyof T
---@param key K
---@return T[K][]
---@overload fun(self: UiaQuery<T>, key: K, n: number): T[K], T[K][]
function UiaQuery:Some(key) end

---@return T["name"][]
function UiaQuery:Names() end

---@generic T, K: keyof T
---@param query UiaQuery<T>
---@param key K
---@return T[K][]
function UiaPick(query, key) end

---@class UiaHolder
UiaHolder = {}

---@param query UiaQuery
function UiaHolder:Fill(query)
	self.name = query:First("name")
	--   ^ hover: (field) name: any
	self.one, self.two = query:First("name", "other")
	--             ^ hover: (field) two: any
end

---@param query UiaQuery
function UiaNames(query) return query:List("name") end
--       ^ hover: (global) function UiaNames(query: UiaQuery)\n  -> any[]

---@class UiaView
UiaView = {}

---@param query UiaQuery
function UiaView:Toggle(query, on)
	if on then
		self.current = query:First("name")
		--   ^ hover: (field) current: any
	else
		self.current = false
	end
	self.count = query:First("name")
	if not self.count then self.count = 5 end
end
