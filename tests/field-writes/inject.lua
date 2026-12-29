-- A field its class doesn't declare is reported once where it is written through a
-- value of the class, at file level as in a function (`field_write_injection`).
---@diagnostic disable: duplicate-set-field

---@return any
local function getThing() return MakeDimmer() end
local cast = getThing()
---@cast cast Dimmer
cast.brand = "Lumo"
--   ^ diag: inject-field
cast.brand = "Glow"
cast.level = 5

local called = MakeDimmer()
called.maker = "Lumo"
--     ^ diag: inject-field
local function setMaker()
	called.maker = "Glow"
	called.year = 2004
	--     ^ diag: inject-field
end

-- Not on the class's own table, whose field it is.
---@class Socket
---@field size number
local Socket = {}
Socket.count = 0
local socket = Socket
socket.total = 0
print(setMaker)
