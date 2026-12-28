---@diagnostic disable: missing-return, unused-local, unknown-local-type

-- The table a call returns keeps what it is where its generics are filled in, however
-- deep they are.
---@generic T
---@param list T[]
---@return table<string, { id: number, items: T[] }>
local function groupBy(list) end
local groups = groupBy({ "a" })
--    ^ hover: (local) groups: table<string, {id: number, items: string[]}>
local id = groups.fruit.id
--    ^ hover: (local) id: number
local typo = groups.fruit.nope
--                        ^ diag: undefined-field
local viaBracket = groups["fruit"].items
--    ^ hover: (local) viaBracket: string[]

---@generic T
---@param list T[]
---@return table<number, T[]>
local function byNumber(list) end
local numbered = byNumber({ "a" })
--    ^ hover: (local) numbered: table<number, string[]>

---@class UiaCount
---@field a number

---@param q UiaQuery<UiaCount>
local function maps(q)
	local lists = q:ListMap("a")
	--    ^ hover: (local) lists: table<string, number[]>
	local fruit = lists.fruit
	--    ^ hover: (local) fruit: number[]
end

-- A function in it that declares a `T` of its own keeps it. (The call resolves again
-- because of the one whose callback's parameter types wait.)
---@class UiaFold<T>
local UiaFold = {}
---@generic K: keyof T, A
---@param key K
---@param fn fun(acc: A, v: T[K]): A
---@return A
function UiaFold:Reduce(key, fn) end
---@type UiaFold<UiaCount>
local fold

---@generic T
---@param x T
---@return T
local function same(x) return x end

---@generic T
---@param msg T
local function sameList(msg)
	local r = {}
	for i = 1, 3 do r[i] = same end
	return r
end
local sum = fold:Reduce("a", function(acc, v) return acc + v end)
local list = sameList("x")
--    ^ hover: (local) list: (fun(x: T): T)[]
local result = list[1](5)
--    ^ hover: (local) result: number
