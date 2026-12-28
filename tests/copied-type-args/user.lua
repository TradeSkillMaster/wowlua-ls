-- A local copied from a generic class's value keeps the value's type args.
---@diagnostic disable: unused-local, unused-function

-- ── Fields of a class another file declares ─────────────────────────────────

function CtaView:Fields(row)
	local declared = self.declared
	--    ^ hover: (local) declared: CtaQuery<CtaRow>
	local a = declared:First("name")
	--    ^ hover: (local) a: string
	local b = declared:First("nme")
	--                        ^ diag: generic-constraint-mismatch
	local c = declared:First("name")
	--                        ^ comp: count, name
	local lateinit = self.lateinit
	--    ^ hover: (local) lateinit: CtaQuery<CtaRow>
	local d, e = lateinit:First("name", "count")
	--       ^ hover: (local) e: number
	local maybe = self.maybe
	--    ^ hover: (local) maybe: CtaQuery<CtaRow>?
	if not maybe then return end
	local g = maybe:First("name")
	--    ^ hover: (local) g: string
	local list = self.pairs
	local h = list:Any().count
	--                   ^ hover: (field) count: number
	local one, two = self.declared, self.other
	local i, j = one:First("name"), two:First("other")
	--    ^ hover: (local) i: string
	CtaUseOther(declared)
	--             ^ diag: type-mismatch
	CtaUseOther(two)
end

-- ── Other locals, calls and parameters ──────────────────────────────────────

---@type CtaQuery<CtaRow>
local typed
local copy = typed
local a = copy:First("name")
--    ^ hover: (local) a: string
local again = copy
local b = again:First("count")
--    ^ hover: (local) b: number
local grouped = (typed)
local c = grouped:First("name")
--    ^ hover: (local) c: string
local made = CtaMakeQuery()
local madeCopy = made
local d = madeCopy:First("name")
--    ^ hover: (local) d: string
local nextQuery = copy.next
local e = nextQuery.next:First("name")
--    ^ hover: (local) e: string

---@param query CtaQuery<CtaRow>
local function readParam(query)
	local copied = query
	return copied:First("count")
end
local f = readParam(typed)
--    ^ hover: (local) f: number

local function getCopy()
	local query = CtaView.declared
	return query
end
local g = getCopy():First("name")
--    ^ hover: (local) g: string

-- ── A local several writes may have given its value ─────────────────────────

local branch
if a then
	branch = CtaView.declared
elseif b then
	branch = CtaMakeQuery()
else
	branch = typed
end
local h = branch:First("name")
--    ^ hover: (local) h: string

local either = CtaView.maybe or CtaMakeQuery()
local i = either:First("name")
--    ^ hover: (local) i: string
local guarded = a and CtaView.declared or nil
local j = guarded and guarded:First("name")
--                    ^ hover: (local) guarded: CtaQuery<CtaRow>

local shared = nil
local function load()
	shared = CtaView.declared
end
local function use()
	local k = shared:First("name")
	--    ^ hover: (local) k: string
	return k
end

-- ── A local read from itself ────────────────────────────────────────────────

local node = CtaView.declared
while a do
	node = node.next
	local k = node:First("name")
	--    ^ hover: (local) k: string
end
local current = CtaView.declared
local function advance()
	current = current.next
	local k = current:First("name")
	--    ^ hover: (local) k: string
	return k
end

-- ── Values whose args differ ────────────────────────────────────────────────

local mixed = CtaView.declared
if a then
	mixed = CtaView.other
end
_ = mixed
--  ^ hover: (local) mixed: CtaQuery {\n  next: CtaQuery,\n  First: fun(self: CtaQuery<T>, ...: K): ...T[K]\n}

-- The value written last is the one read.
local rewritten = CtaView.declared
rewritten = CtaView.other
-- ^ hover: (local) rewritten: CtaQuery<CtaOtherRow>
local k = rewritten:First("other")
--    ^ hover: (local) k: string
_ = rewritten:First("name")
--                   ^ diag: generic-constraint-mismatch

-- A type written on the local is the one it has.
---@type CtaQuery<CtaOtherRow>
local retyped = CtaView.declared
_ = retyped:First("other")
_ = retyped:First("name")
--                 ^ diag: generic-constraint-mismatch

-- A reassignment shows the args of the value it writes.
local swapped = CtaView.declared
swapped = CtaView.pairs
-- ^ hover: (local) swapped: CtaPairs<string, CtaRow>

-- ── Locals read from each other ─────────────────────────────────────────────

local ahead = CtaView.declared
local behind = CtaView.declared
local function walk()
	behind = ahead.next
	ahead = behind.next
end
local function readBoth()
	local first = behind:First("name")
	--    ^ hover: (local) first: string
	local second = ahead:First("name")
	--    ^ hover: (local) second: string
	return first, second
end

-- Only one of them has a value from elsewhere.
local left, right
left = CtaView.declared
local function step()
	right = left.next
	left = right.next
end
local function readStep()
	local first = right:First("name")
	--    ^ hover: (local) first: string
	local second = left:First("nme")
	--                         ^ diag: generic-constraint-mismatch
	return first, second
end

-- ── A field written values whose args differ ────────────────────────────────

local pools = {}
function pools:Setup(wide)
	if wide then
		self.differs = CtaMakeQuery()
		self.agrees = CtaMakeQuery()
	else
		self.differs = CtaMakeOtherQuery()
		self.agrees = CtaMakeQuery()
	end
	self.param = CtaMakeQuery()
end
---@param query CtaQuery<CtaOtherRow>
function pools:SetParam(query)
	self.param = query
end
function pools:Use()
	-- Either may be read, so neither's rows are checked against.
	local differs = self.differs
	differs:First("name")
	differs:First("other")
	self.differs:First("other")
	CtaUseOther(differs)
	local param = self.param
	param:First("other")
	local agrees = self.agrees
	--    ^ hover: (local) agrees: CtaQuery<CtaRow>
	agrees:First("nme")
	--            ^ diag: generic-constraint-mismatch
end

-- ── Arguments projected from a type arg ─────────────────────────────────────

---@type CtaSignal<fun(id: number, name: string)>
local signal
signal:Fire(1)
-- ^ diag: missing-parameter
local signalCopy = signal
signalCopy:Fire(1, "a")
signalCopy:Fire(1)
-- ^ diag: missing-parameter
CtaView.signal:Fire(1, "a")
CtaView.signal:Fire(1)
-- ^ diag: missing-parameter
