---@diagnostic disable: missing-return, create-global, unused-vararg

---@class NtaRow
---@field name string
---@field count number

---@class NtaOther
---@field label string

---@class NtaQuery<T>
---@field first T
NtaQuery = {}
---@generic K: keyof T
---@param key K
---@return T[K]
function NtaQuery:Get(key) end
---@return self
function NtaQuery:Where() return self end

-- A map class, whose instantiations have the key and value types too.
---@class NtaDict<K, V> : table<K, V>
NtaDict = {}
---@return V
function NtaDict:Any() end
---@class NtaRowsByName : table<string, NtaQuery<NtaRow>>

-- A class inheriting the generic one with args of its own.
---@class NtaOtherQuery : NtaQuery<NtaOther>
---@return NtaOtherQuery
function NtaInherited() end

---@class NtaWrapper<T>
---@field inner NtaQuery<NtaQuery<T>>

---@return NtaQuery<NtaRow>
function NtaRows() end
---@return string
function NtaKey() end
---@return NtaQuery<NtaOther>
function NtaOthers() end

---@class NtaView: NtaViewBase
---@field list NtaQuery<NtaRow>[]
---@field map table<string, NtaQuery<NtaRow>>
---@field shape {q: NtaQuery<NtaRow>, maybe?: NtaQuery<NtaRow>}
---@field nested NtaQuery<NtaQuery<NtaRow>>
---@field get fun(): NtaQuery<NtaRow>
---@field tuple [NtaQuery<NtaRow>, number]
---@field dicts NtaDict<string, NtaQuery<NtaRow>>
---@field mixed (NtaQuery<NtaRow> | NtaQuery<NtaOther>)[]
NtaView = {}
function NtaView:Init()
	self.appended = {}
	self.appended[1] = NtaRows()
	self.inserted = { NtaRows() }
	self.byName = {}
	self.byName.rows = NtaRows()
	self.grouped = { { NtaRows() } }
	self.differing = { NtaRows(), NtaOthers() }
	self.inherited = { NtaRows(), NtaInherited() }
	self.extended = { NtaRows() }
	self.extended[2] = NtaOthers()
	self.shared = { NtaRows() }
	self.sharedMap = {}
	self.sharedMap[NtaKey()] = NtaRows()
	self.sharedInserts = {}
	self.sharedInserts[1] = NtaRows()
	_ = self.shared[2]:Get("label")
	self.scoped = { NtaRows() }
	self.unshared = { NtaRows() }
	self.assigned = { NtaRows() }
	self.pushed = { NtaRows() }
	self.namesake = { NtaRows() }
	self.inBase = { NtaRows() }
	self.inDerived = { NtaRows() }
	self.inMixin = { NtaRows() }
	self.records = { { query = NtaRows(), id = 1 }, { query = NtaOthers(), id = 2 } }
end
---@param func fun(query: NtaQuery<NtaRow>)
function NtaView:Each(func) end
---@return NtaQuery<NtaRow>[]
function NtaView:GetList() end

---@generic T
---@param value T
---@return T
function NtaSame(value) end
---@generic T
---@param list T[]
---@return T
function NtaFirstOf(list) end
---@generic T
---@param value T
---@return NtaDict<string, NtaQuery<T>>
function NtaDictOf(value) end
---@generic U
---@param outer NtaQuery<NtaQuery<U>>
---@return U
function NtaInner(outer) end
---@generic T
---@param value T
---@return NtaQuery<T>
function NtaQueryOf(value) end
