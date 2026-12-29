---@diagnostic disable: unused-local, unused-function

---@param view NtaView
local function loops(view)
	for _, query in ipairs(view.list) do
		local looped = query:Get("name")
		--    ^ hover: (local) looped: string
	end
	for _, query in pairs(view.map) do
		local loopedMap = query:Get("name")
		--    ^ hover: (local) loopedMap: string
	end
	for _, query in ipairs(view:GetList()) do
		local loopedCall = query:Get("name")
		--    ^ hover: (local) loopedCall: string
	end
	for _, query in ipairs(view.appended) do
		local loopedWritten = query:Get("name")
		--    ^ hover: (local) loopedWritten: string
	end
	local extended = { NtaRows() }
	tinsert(extended, NtaOthers())
	for _, query in ipairs(extended) do
		_ = query:Get("label")
	end
	for _, group in ipairs({ { NtaRows() }, { NtaOthers() } }) do
		_ = group[1]:Get("label")
	end
	for _, record in ipairs(view.records) do
		_ = record.query:Get("label")
	end
	for _, query in ipairs(view.sharedInserts) do
		_ = query:Get("label")
	end
end
