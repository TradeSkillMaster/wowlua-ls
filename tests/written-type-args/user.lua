---@diagnostic disable: unused-local, unused-function
-- The type args of a generic class's value another file writes without an annotation.
local _, ns = ...

---@param view WtaView
---@param sub WtaSubView
local function fields(view, sub)
	local made = view.made
	--    ^ hover: (local) made: WtaQuery<WtaRow>
	--                ^ hover: (field) made: WtaQuery<WtaRow>
	local a = made:Get("name")
	--    ^ hover: (local) a: string
	local b = view.made:Get("count")
	--    ^ hover: (local) b: number
	view.made:Get("nme")
	--             ^ diag: generic-constraint-mismatch
	local c = view.made.first
	--    ^ hover: (local) c: WtaRow {\n  name: string,\n  count: number\n}
	local d = view.made.next:Get("name")
	--    ^ hover: (local) d: string
	local e = sub.made:Get("name")
	--    ^ hover: (local) e: string
	local f = view.cached:Get("name")
	--    ^ hover: (local) f: string
	local f2 = view.fallback:Get("name")
	--    ^ hover: (local) f2: string
	local g = view.cleared and view.cleared:Get("name")
	--                              ^ hover: (field) cleared: WtaQuery<WtaRow>?
	--    ^ hover: (local) g: string?
	local h = view.chained:Get("name")
	--    ^ hover: (local) h: string
	local i = view.shape:Get("width")
	--    ^ hover: (local) i: number
	local j = WtaView.static:Get("name")
	--    ^ hover: (local) j: string
end

---@param view WtaView
local function severalWriters(view)
	local a = view.shared:Get("name")
	--    ^ hover: (local) a: string
	local b = view.reset and view.reset:Get("name")
	--    ^ hover: (local) b: string?
	-- Either value may be there, so neither's rows are checked against.
	view.differs:Get("name")
	view.differs:Get("other")
	view.differsAcross:Get("name")
	view.differsAcross:Get("other")
	view.either:Get("other")
	view.viaField:Get("other")
	view.fromOption:Get("other")
	view.passed:Get("other")
	view:FromOptions({}):Get("other")
	view:OptionOr({}):Get("other")
	WtaTwice:Get("name")
	WtaTwice:Get("other")
	view.untyped:Get("anything")
	view.kept:Get("anything")
	view.stream:Send(1)
	if view.declared then view.declared:Send(1) end
end

local function tables()
	local a = WtaHolder.entry:Get("name")
	--    ^ hover: (local) a: string
	local b = WtaHolder.later:Get("name")
	--    ^ hover: (local) b: string
	local c = WtaGlobal:Get("name")
	--    ^ hover: (local) c: string
	local global = WtaGlobal
	--    ^ hover: (local) global: WtaQuery<WtaRow>
	--             ^ hover: (global) WtaGlobal: WtaQuery<WtaRow>
	WtaGlobal:Get("nme")
	--             ^ diag: generic-constraint-mismatch
	local d = WtaHeld:Get("name")
	--    ^ hover: (local) d: string
	local e = ns.query:Get("name")
	--    ^ hover: (local) e: string
	local f = ns.sub.query:Get("name")
	--    ^ hover: (local) f: string
end

---@param view WtaView
local function returns(view)
	local a = view:GetMade():Get("name")
	--    ^ hover: (local) a: string
	view:GetMade():Get("nme")
	--                  ^ diag: generic-constraint-mismatch
	local found = view:FindMade(1)
	--    ^ hover: (local) found: WtaQuery<WtaRow>?
	local b = found and found:Get("name")
	--    ^ hover: (local) b: string?
	local _, second = view:GetPair()
	local c = second:Get("name")
	--    ^ hover: (local) c: string
	view:GetEither():Get("name")
	view:GetEither():Get("other")
end
