---@diagnostic disable: unused-local
-- A field of a workspace class the scan typed (a `{}` its methods fill): another
-- file's listing of the class shows it as a read of it does, by the class harvest
-- (round_class_listing_user.lua).
---@class RoundListedKinds
RoundListedKinds = {}
RoundListedKinds.names = {}

function RoundListedKinds:Add(name)
    table.insert(self.names, "kind")
end
