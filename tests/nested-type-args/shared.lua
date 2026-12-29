---@diagnostic disable: unused-function

-- Adds elements with other type args to lists and maps that `NtaView:Init` builds.
---@param view NtaView
local function add(view)
	local shared = view.shared
	shared[2] = NtaOthers()
	view.sharedMap[NtaKey()] = NtaOthers()
	tinsert(view.sharedInserts, NtaOthers())
	-- Neither of these stores an element that could have type args of its own.
	view.appended[2] = nil
	NtaSame(view.inserted, view)
end

-- A local of one function is no other's, and may be given the list later.
---@param view NtaView
local function scoped(view)
	local list = view.scoped
	list[2] = NtaOthers()
	local later
	later = view.assigned
	later[2] = NtaOthers()
end
---@param view NtaView
local function reads(view)
	local list = view.unshared
	return list[1]
end

-- Through the addon's own function storing into its argument.
local _, ns = ...
---@generic T
---@param list T[]
---@param value T
---@stores-into 1
function ns.NtaPush(list, value) end
---@param view NtaView
local function pushed(view)
	ns.NtaPush(view.pushed, NtaOthers())
end

-- A method's own field is one of its class's objects.
---@class NtaUnrelated
local Unrelated = {}
function Unrelated:Add()
	self.namesake[2] = NtaOthers()
end
---@class NtaViewBase
local ViewBase = {}
function ViewBase:Add()
	self.inBase[2] = NtaOthers()
end
---@class NtaViewDerived: NtaView
local ViewDerived = {}
function ViewDerived:Add()
	local list = self.inDerived
	list[2] = NtaOthers()
end
-- Whatever object has this mixed in.
local ViewMixin = {}
function ViewMixin:Add()
	self.inMixin[2] = NtaOthers()
end
