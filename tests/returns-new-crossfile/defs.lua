local _, ns = ...

-- A local copy of a local mixin, with methods of its own, exported through the
-- namespace and as a global: other files read its own methods and the mixin's.
local LayoutBase = {}
function LayoutBase:Init(kind) self.kind = kind end
function LayoutBase:GetKind() return "base" end

local ListLayout = CreateFromMixins(LayoutBase)
function ListLayout:Init() self.items = {} end
function ListLayout:GetItems() return self.items end

ns.ListLayout = ListLayout
CrossListLayoutMixin = ListLayout
