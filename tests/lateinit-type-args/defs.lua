---@diagnostic disable: missing-return, create-global, unused-vararg

---@class LtaRow
---@field name string
---@field count number

---@class LtaOtherRow
---@field other string

---@class LtaQuery<T>
LtaQuery = {}

---@generic K: keyof T
---@param ... K
---@return ...T[K]
function LtaQuery:First(...) end

---@alias LtaLateQuery<R> LtaQuery<R>!

---@class LtaView
---@field declared LtaQuery<LtaRow>!
---@field optional LtaQuery<LtaRow>?!
---@field aliased LtaLateQuery<LtaRow>
---@field secret secret<LtaQuery<LtaRow>>!
LtaView = {}

function LtaView:Init()
	self.plain = nil ---@type LtaQuery<LtaRow>
	self.lateinit = nil ---@type LtaQuery<LtaRow>!
end

---@class LtaHolder<T>
---@field inner LtaQuery<T>!
LtaHolder = {}

---@return LtaQuery<LtaRow>!
function LtaMakeQuery() end

---@return LtaQuery<LtaRow>?
function LtaFindQuery() end

---@param query LtaQuery<LtaOtherRow>
function LtaUseOther(query) end

---@param query LtaQuery<LtaOtherRow>!
function LtaUseOtherLate(query) end

---@param query string|LtaQuery<LtaOtherRow>!
function LtaUseOtherOrName(query) end

-- ── Read in the file that declares the fields ───────────────────────────────

function LtaView:Use()
	local a = self.plain:First("name")
	--    ^ hover: (local) a: string
	local b = self.lateinit:First("name")
	--             ^ hover: (field) lateinit: LtaQuery<LtaRow>!
	local c = self.declared:First("name")
	--             ^ hover: (field) declared: LtaQuery<LtaRow>!
	local d = self.lateinit:First("nme")
	--                              ^ diag: generic-constraint-mismatch
	local e, f = self.lateinit:First("name", "count")
	--       ^ hover: (local) f: number
	return a, b, c, d, e, f
	--        ^ hover: (local) b: string
end

function LtaView:UseMore()
	local a = self.declared:First("name")
	--    ^ hover: (local) a: string
	local b = self.declared:First("nme")
	--                              ^ diag: generic-constraint-mismatch
	local c = self.optional:First("name")
	--    ^ hover: (local) c: string
	local d = self.aliased:First("name")
	--    ^ hover: (local) d: string
	local e = self.secret:First("name")
	--    ^ hover: (local) e: string
	return a, b, c, d, e
end

-- A local and a parameter typed the same way.
---@param query LtaQuery<LtaRow>!
function LtaReadParam(query)
	local a = query:First("count")
	--    ^ hover: (local) a: number
	---@type LtaQuery<LtaRow>!
	local late = nil
	local b = late:First("name")
	--    ^ hover: (local) b: string
	return a, b
end
