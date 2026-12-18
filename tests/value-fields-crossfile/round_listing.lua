---@diagnostic disable: unused-local
-- Tables whose fields are written calls, which the build only says exist: their
-- type is this file's, which another file's hover listing them shows at any depth
-- and its iteration of them yields (round_listing_user.lua).
RoundListing = {}

---@return string
function RoundListing.MakeName() return "" end

RoundListing.Inner = { frame = CreateFrame("Frame"), name = RoundListing.MakeName() }

RoundListing.Options = { First = RoundListing.MakeName(), Second = RoundListing.MakeName() }

---@class RoundListedClass
RoundListedClass = {}
RoundListedClass.frame = CreateFrame("Frame")
RoundListedClass.name = RoundListing.MakeName()
