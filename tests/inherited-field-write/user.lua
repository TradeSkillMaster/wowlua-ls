-- The classes of defs.lua, written through in another file.
---@param square Square
local function fill(square, raw)
	square.kind = raw
	square.size = "text"
	--            ^ diag: field-type-mismatch
	square.side = "text"
	--            ^ diag: field-type-mismatch
	square.secret = 1
	--     ^ diag: access-protected
	square.kind, square.size = "square", 4
	local kind, size, note = square.kind, square.size, square.note
	--    ^ hover: (local) kind: string
	--          ^ hover: (local) size: number
	--                ^ hover: (local) note: string?
	return kind, size, note
end

-- A receiver whose class comes of a call.
local made = MakeSquare()
made.size = "text"
--          ^ diag: field-type-mismatch
print(made.size)
--         ^ hover: (field) size: number
print(fill)

---@param holder ButtonHolder
---@param widget LabelWidget
local function read(holder, widget)
	holder.frame:SetText("text")
	print(holder.frame, holder.owner, holder.items.first, holder.raw, holder.state, holder.count, holder.total)
	--           ^ hover: (field) frame: Button
	--                         ^ hover: (field) owner: Tile
	--                                             ^ hover: (field) first: number
	--                                                           ^ hover: (field) raw: string
	--                                                                       ^ hover: (field) state: "on" | "off"
	--                                                                                     ^ hover: (field) count: number
	--                                                                                                   ^ hover: (field) total: string
	print(widget.width, widget.height)
	--           ^ hover: (field) width: string | number | false | nil
	--                         ^ hover: (field) height: string | number | nil
end
print(read)
