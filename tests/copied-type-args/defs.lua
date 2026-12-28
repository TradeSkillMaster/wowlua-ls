---@diagnostic disable: missing-return, create-global, inject-field, unused-vararg

---@class CtaRow
---@field name string
---@field count number

---@class CtaOtherRow
---@field other string

---@class CtaQuery<T>
---@field next CtaQuery<T>
CtaQuery = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function CtaQuery:First(...) end

---@class CtaPairs<K, V>
CtaPairs = {}
---@return V
function CtaPairs:Any() end

---@return CtaQuery<CtaRow>
function CtaMakeQuery() end

---@return CtaQuery<CtaOtherRow>
function CtaMakeOtherQuery() end

---@class CtaSignal<F>
CtaSignal = {}
---@param ... params<F>
function CtaSignal:Fire(...) end

---@param query CtaQuery<CtaOtherRow>
function CtaUseOther(query) end

---@class CtaView
---@field declared CtaQuery<CtaRow>
---@field maybe CtaQuery<CtaRow>?
---@field other CtaQuery<CtaOtherRow>
---@field pairs CtaPairs<string, CtaRow>
---@field signal CtaSignal<fun(id: number, name: string)>
CtaView = {}

function CtaView:Init()
	self.lateinit = nil ---@type CtaQuery<CtaRow>!
	self.made = CtaMakeQuery()
end

-- A field typed by the call written to it, read in the file that writes it.
function CtaView:Use()
	local made = self.made
	--    ^ hover: (local) made: CtaQuery<CtaRow>
	return made:First("nme")
	--                 ^ diag: generic-constraint-mismatch
end
