-- Lateinit fields of generic classes (`LtaQuery<LtaRow>!`), declared in `defs.lua`.
---@diagnostic disable: unused-local

local lateinit = LtaView.lateinit:First("name")
--    ^ hover: (local) lateinit: string
local declared = LtaView.declared:First("name")
--    ^ hover: (local) declared: string
local optional = LtaView.optional:First("name")
--    ^ hover: (local) optional: string
local aliased = LtaView.aliased:First("name")
--    ^ hover: (local) aliased: string
local secret = LtaView.secret:First("name")
--    ^ hover: (local) secret: string

local _ = LtaView.lateinit:First("nme")
--                                 ^ diag: generic-constraint-mismatch
_ = LtaView.declared:First("nme")
--                           ^ diag: generic-constraint-mismatch
_ = LtaView.lateinit:First("name")
--                           ^ comp: count, name

function LtaView:Other()
	local count = self.lateinit:First("count")
	--    ^ hover: (local) count: number
	return count
end

-- The class's own type parameter, bound by the receiver.
---@type LtaHolder<LtaRow>
local holder
local inner = holder.inner:First("name")
--    ^ hover: (local) inner: string

local returned = LtaMakeQuery():First("name")
--    ^ hover: (local) returned: string

-- The args are checked where the field is passed on, as without the `!`.
LtaUseOther(LtaView.plain)
--             ^ diag: type-mismatch
LtaUseOther(LtaView.lateinit)
--             ^ diag: type-mismatch
LtaUseOther(LtaView.declared)
--             ^ diag: type-mismatch
LtaUseOtherLate(LtaView.plain)
--                 ^ diag: type-mismatch
LtaUseOtherLate(LtaView.lateinit)
--                 ^ diag: type-mismatch
LtaUseOtherOrName(LtaView.plain)
--                   ^ diag: type-mismatch
---@type LtaQuery<LtaOtherRow>
local other
LtaUseOtherLate(other)
LtaUseOtherOrName(other)
LtaUseOtherOrName("name")

-- A function's hover names the args of what it returns.
_ = LtaMakeQuery
--       ^ hover: (global) function LtaMakeQuery()\n  -> LtaQuery<LtaRow>
_ = LtaFindQuery
--       ^ hover: (global) function LtaFindQuery()\n  -> LtaQuery<LtaRow>?
