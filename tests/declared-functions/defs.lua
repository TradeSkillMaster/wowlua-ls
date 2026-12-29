-- Classes whose fields declare functions, written to in test.lua.

---@class DfRow
---@field id number

---@alias DfHandler fun(row: DfRow, index: number)

---@class DfView
---@field onClick fun(row: DfRow, button: string)
---@field onEnter? fun(self: DfView, row: DfRow)
---@field onLeave DfHandler
---@field handlers table<string, fun(row: DfRow)>
---@field hooks (fun(row: DfRow))[]
---@field either (fun(row: DfRow)) | (fun(text: string))
---@field loose function
---@field child DfView
DfView = {}

-- What a caller passes: every field may be left out.
---@class DfSpec
---@field onClick? fun(row: DfRow, button: string)
---@field onLeave? DfHandler
---@field handlers? table<string, fun(row: DfRow)>
---@field hooks? (fun(row: DfRow))[]
---@field child? DfSpec

---@class DfTable: DfView
---@field height number

---@class DfList<T>
---@field each fun(item: T, index: number)
---@field sorters table<string, fun(a: T, b: T): boolean>
---@field onSelect? fun(self: DfList<T>, item: T)

---@class DfTree<T>: DfList<T>
---@field root T

---@param list DfList<DfRow>
function DfSetList(list) end

-- What is walked by an addon's own iterator, whose returns nothing says.
---@enum DfKind
DfKind = { Small = 1, Large = 2 }
---@class DfConstants
DfConstants = { width = 1, height = 2 }
