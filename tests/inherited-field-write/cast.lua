-- A `---@type` on a write through one value is no declaration for the class's others.
local cast, plain = MakeSquare(), MakeSquare()
---@type string
cast.side = "text"
---@type string
cast.size = "text"
plain.side = 5
plain.size = 5
plain.side = "text"
--           ^ diag: field-type-mismatch
plain.size = "text"
--           ^ diag: field-type-mismatch

-- Nor through a value of this file's subclass.
---@class Brick: Square
local Brick = {}
---@return Brick
local function makeBrick() return Brick end
local castBrick, plainBrick = makeBrick(), makeBrick()
---@type string
castBrick.side = "text"
plainBrick.side = 5
plainBrick.side = "text"
--                ^ diag: field-type-mismatch
