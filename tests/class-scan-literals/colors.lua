-- An `@enum`'s constructor entries are its values: they keep the enum's type
-- in every file.
local _, ns = ...

---@enum LitColor
ns.Colors = {
    Red = "ff0000",
    Blue = "0000ff",
}
