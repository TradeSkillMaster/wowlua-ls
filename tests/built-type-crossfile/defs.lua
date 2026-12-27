---@diagnostic disable: create-global, unused-local, unused-function, shadowed-local
-- Builder chains wherever a file writes one: `user.lua` reads the types they name.
local private = {}

private.a = Schema.New("TopRow"):AddString("name"):Commit()

function private.Load()
	private.b = Schema.New("FunctionRow"):AddString("name"):Commit()
	if private.a then
		private.branch = Schema.New("BranchRow"):AddString("retail"):Commit()
	else
		private.branch = Schema.New("BranchRow"):AddString("classic"):Commit()
	end
	local first, second = 1, Schema.New("SecondRow"):AddString("name"):Commit()
end

OnLoad(function()
	private.c = Schema.New("CallbackRow"):AddString("name"):Commit()
	OnLoad(function()
		Keep(Schema.New("ArgumentRow"):AddString("name"):Commit())
	end)
end)

local addon = {}
function addon:OnInitialize()
	self.rows = {
		entry = Schema.New("EntryRow"):AddString("name"):Commit(),
	}
end

local function build()
	return Schema.New("ReturnedRow"):AddString("name"):Commit()
end

-- The builder under another name than its class.
local function aliased()
	local lib = { Rows = Schema }
	return lib.Rows.New("AliasedRow"):AddString("name"):Commit()
end

private.d = Factory.Make("FactoryRow"):AddString("name"):Commit()
OnLoad(function()
	private.d2 = MakeSchema("GlobalFactoryRow"):AddString("name"):Commit()
end)

private.e = Schema.New("MappedRow"):AddMapped("num", GetMap()):Commit()
--      ^ hover: (field) e: MappedRow {
local ownNum = private.e.num
--    ^ hover: (local) ownNum: number

OnLoad(function()
	private.f = Schema.New("MixedRow")
		:AddString("name")
		:AddMapped("item", GetGemMap())
		:AddOptionalMapped("maybe", GetMap())
		:AddDeferredMapped("later", GetGemMap())
		:AddMappedList("list", GetGemMap())
		:AddObject("named", "Gem")
		:AddObject("held", Gem)
		:AddMapped("unknown", UnknownMap)
		--                    ^ diag: undefined-global
		:CommitRows()
end)

OnLoad(function()
	private.g = Schema.New("DeferredRow"):AddDeferredMapped("later", GetGemMap()):AddOptionalMapped("maybe", GetMap()):Commit()
end)

-- A `@class` of the built type's name: its `@field`s win, the builder types the rest.
OnLoad(function()
	private.overlaid = Schema.New("OverlaidRow"):AddMapped("num", GetMap()):AddMapped("own", GetMap()):Commit()
	local num, own, extra = private.overlaid.num, private.overlaid.own, private.overlaid.extra
	--    ^ hover: (local) num: number
	--         ^ hover: (local) own: string
	--              ^ hover: (local) extra: boolean
end)

---@class OverlaidRow
---@field own string
---@field extra boolean

-- Calls to other functions of those names build nothing.
local function others()
	Timer.New("TimerName"):Start()
	private.a.cache:New("CacheName")
	--        ^ diag: undefined-field
	Factory.Labeled("LabelName")
	Pool.New("PoolName"):Commit()
end

-- ── A builder kept and extended by later statements ──────────────────────

OnLoad(function()
	local s = Schema.New("KeptRow"):AddString("first")
	s:AddString("second")
	s = s:AddMapped("third", GetMap())
	for _ = 1, 2 do
		s:AddNumber("looped")
	end
	Keep(s:Commit())
	-- Another builder of that name, and a parameter hiding it.
	do
		local s = Schema.New("InnerRow"):AddString("inner")
		s:AddString("innerSecond")
	end
	local function add(s)
		s:AddString("notKept")
	end
	add(s)
	s:AddString("last")
end)

function private.LoadField()
	private.schema = Schema.New("FieldRow"):AddString("first")
	private.schema:AddNumber("second")
	private.row = private.schema:AddString("third"):Commit()
	-- What was built isn't a builder.
	private.row:AddString("notBuilt")
	--          ^ diag: undefined-field
end

-- ── One name, different types by branch ──────────────────────────────────

function private.LoadBranches(retail)
	if retail then
		private.conflict = Schema.New("ConflictRow"):AddNumber("id"):AddString("same"):Commit()
	else
		private.conflict = Schema.New("ConflictRow"):AddString("id"):AddString("same"):Commit()
	end
end

-- ── Inherited builder methods, extended types, parentheses ───────────────

OnLoad(function()
	private.sub = SubSchema.Start("SubRow"):AddString("name"):AddFlag("flag"):Commit()
	private.sub2 = SubSchema.New("SubRow2"):AddString("name"):Commit()

	private.child = Schema.New("BaseRow"):AddString("base"):Extend("ChildRow"):AddNumber("child"):Commit()
	local base = Schema.New("KeptBaseRow"):AddMapped("base", GetMap())
	base:Extend("KeptChildRow"):AddString("child"):Commit()

	private.group = (Schema.New("GroupRow"):AddString("first")):AddString("second"):Commit()
end)

-- ── A `@class` overlay `lib.lua` declares ────────────────────────────────

OnLoad(function()
	private.over = Schema.New("LibOverlaidRow"):AddMapped("own", GetMap()):AddMapped("num", GetMap()):Commit()
	local num, own, extra = private.over.num, private.over.own, private.over.extra
	--    ^ hover: (local) num: number
	--         ^ hover: (local) own: string
	--              ^ hover: (local) extra: boolean
end)

-- ── Builders of one function name, on a table ────────────────────────────

local lib = Builders
OnLoad(function()
	private.text = Builders.RowSchema.Define("TextRow"):AddText("text"):Finish()
	private.toggle = lib.SettingsSchema.Define("ToggleRow"):AddToggle("on"):Finish()
	private.aliasedText = lib.RowSchema.Define("AliasedTextRow"):AddText("text"):Finish()
end)

-- ── Chains only the engine follows ───────────────────────────────────────

Built = {}
function Built.Load(retail, keys)
	local late
	if retail then
		late = Schema.New("LateRow"):AddString("retail")
	else
		late = Schema.New("LateRow"):AddString("classic")
	end
	late = late:AddMapped("extra", GetMap())
	Built.late = late:Commit()

	local first = Schema.New("CopyRow"):AddString("name")
	local copy = first
	copy = copy:AddDeferredMapped("extra", GetGemMap())
	Built.copy = copy:Commit()

	local dynamic = Schema.New("DynamicRow"):AddString("name")
	for i = 1, #keys do
		dynamic = dynamic:AddString(keys[i])
	end
	Built.dynamic = dynamic:Commit()

	Built.shared = SharedBuilder:Extend("SharedChildRow"):AddString("own"):Commit()
end
