---@diagnostic disable: unused-local
-- A hover listing another file's table shows a nested table's fields as reads
-- of them would, though nothing here reads them.
local all = RoundListing
--    ^ hover: (local) all: {\n  Inner: {frame: Frame, name: string},\n  MakeName: fun(): string,\n  Options: {First: string, Second: string}\n}

-- A class listed through this file's `---@class` local shows the class's fields
-- as their file types them.
---@class RoundListedClass
local listed = RoundListedClass
--    ^ hover: (local) listed: RoundListedClass {\n  frame: Frame,\n  name: string\n}

-- Iterating another file's record yields its entries as reads of them give them.
for _, option in pairs(RoundListing.Options) do
--     ^ hover: (local) option: string
end
