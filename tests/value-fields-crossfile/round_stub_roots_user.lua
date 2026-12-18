---@diagnostic disable: unused-local, empty-block
for major in LibStub:IterateLibraries() do
end
local iterate = LibStub.IterateLibraries
--    ^ hover: (local) function iterate(self)\n  -> fun(): string, table
local kinds = C_Timer.RoundKinds
--    ^ hover: (local) kinds: {\n  first: number,\n  second: string\n}
local prefix = C_Timer.RoundPrefix
--    ^ hover: (local) prefix: string
