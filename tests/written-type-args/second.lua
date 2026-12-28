---@diagnostic disable: unused-local
-- Another file writing the fields.
function WtaView:Reload()
	self.shared = WtaMake()
	self.reset = nil
	self.differsAcross = WtaMakeOther()
end

-- A file that only clears a field reads what the others write there.
function WtaView:UseReset()
	if not self.reset then return end
	local a = self.reset:Get("name")
	--    ^ hover: (local) a: string
	return a
end

-- One writing it too reads its own writes beside theirs.
function WtaView:UseShared()
	self.shared:Get("nme")
	--               ^ diag: generic-constraint-mismatch
	self.differsAcross:Get("name")
	self.differsAcross:Get("other")
end

---@diagnostic disable-next-line: create-global
WtaTwice = WtaMakeOther()
