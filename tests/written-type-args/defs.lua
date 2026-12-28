---@diagnostic disable: missing-return, create-global, duplicate-set-field, inject-field, unused-local
local _, ns = ...

---@class WtaRow
---@field name string
---@field count number

---@class WtaOtherRow
---@field other string

---@class WtaQuery<T>
---@field next WtaQuery<T>
---@field first T
WtaQuery = {}
---@generic K: keyof T
---@param key K
---@return T[K]
function WtaQuery:Get(key) end

---@return WtaQuery<WtaRow>
function WtaMake() end
---@return WtaQuery<WtaOtherRow>
function WtaMakeOther() end
---@generic T
---@param row T
---@return WtaQuery<T>
function WtaMakeOf(row) end

---@class WtaStream<T>
WtaStream = {}
---@param value T
function WtaStream:Send(value) end
---@generic T
---@param initial fun(): T
---@return WtaStream<T>
function WtaMakeStream(initial) end

-- None of what follows is annotated: the calls written there say all there is.
---@class WtaView
---@field declared WtaStream?
WtaView = {}
WtaView.static = WtaMake()
function WtaView:Init(row)
	self.made = WtaMake()
	self.cached = self.cached or WtaMake()
	self.fallback = (self.fallback or self.made) or WtaMake()
	self.cleared = nil
	self.chained = WtaMake().next
	self.shape = WtaMakeOf({ width = 1 })
	self.shared = WtaMake()
	self.reset = WtaMake()
	self.differs = WtaMake()
	self.differsAcross = WtaMake()
	self.untyped = WtaMakeOf(row)
	-- A stream with nothing to start with is sent values later.
	self.stream = WtaMakeStream(function() return nil end)
	self.stream:Send(1)
	self.declared = WtaMakeStream(function() return nil end)
	self.declared:Send(1)
	if row then
		self.differs = WtaMakeOther()
	end
end
function WtaView:Load()
	self.cleared = WtaMake()
	self.stream:Send(1)
	if self.declared then self.declared:Send(1) end
end
function WtaView:Clear()
	self.cleared = nil
end

---@class WtaSubView : WtaView
WtaSubView = {}

WtaHolder = { entry = WtaMake() }
WtaHolder.later = WtaMake()

WtaGlobal = WtaMake()
WtaTwice = WtaMake()
local held = WtaMake()
WtaHeld = held

ns.query = WtaMake()
ns.sub = { query = WtaMake() }

-- What a function without `@return` gives carries them too.
function WtaView:GetMade()
	return self.made
end
function WtaView:FindMade(row)
	if not row then return nil end
	return self.made
end
function WtaView:GetPair()
	return 1, WtaMake()
end
function WtaView:GetEither(row)
	if row then return WtaMake() end
	return WtaMakeOther()
end

-- A value nothing types may have any args.
function WtaView:FromOptions(opts, flag)
	self.own = WtaMakeOther()
	self.either = flag and WtaMakeOther() or WtaMake()
	self.viaField = self.own or WtaMake()
	self.fromOption = opts.query or WtaMake()
	self.passed = opts
	self.passed = WtaMake()
	if flag then return opts.query end
	return WtaMake()
end
function WtaView:OptionOr(opts)
	return opts.query or WtaMake()
end
function WtaView:UseEither()
	self.either:Get("other")
	self.viaField:Get("other")
	self.fromOption:Get("other")
end

---@generic T
---@param row T
---@return WtaQuery<T>
function WtaView:Keep(row)
	self.kept = WtaMakeOf(row)
	return self.kept
end

local either = WtaView:GetEither(1)
either:Get("name")
either:Get("other")
local own = WtaView:GetMade()
--    ^ hover: (local) own: WtaQuery<WtaRow>
function WtaView:UseCached()
	return self.cached:Get("nme")
	--                      ^ diag: generic-constraint-mismatch
end
