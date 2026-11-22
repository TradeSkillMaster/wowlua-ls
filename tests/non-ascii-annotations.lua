-- Non-ASCII names in annotations and comments: classes, parents, fields,
-- params, generics and `@as` casts named in Cyrillic, CJK and astral-plane
-- letters. Annotation code that searches comment text by byte offset must step
-- over whole characters.

---@class Frame_Окно : Окно
-- ^ diag: undefined-doc-class ~Окно

---@class Панель
---@field ширина number
---@field 名前 string
local Панель = {}

---@class ДочерняяПанель : Панель
---@field 𝔸 boolean

---@param БПанель string
---@param панель Панель
---@return number
local function width(БПанель, панель)
    return #БПанель + панель.ширина
end

---@param Панель2 НетТакогоТипа
local function missing(Панель2) return Панель2 end
-- ^ diag: undefined-doc-name ~НетТакогоТипа

---@generic Т
---@param значение Т
---@return Т
local function same(значение) return значение end

---@type ДочерняяПанель
local child = {ширина = 1, 名前 = "x", 𝔸 = true}

local w = width("abc", child)
--    ^ hover: (local) w: number
local s = same(child)
--    ^ hover: (local) s: ДочерняяПанель
local c = child --[[@as Панель]]
--    ^ hover: (local) c: Панель
local n = child.名前
--    ^ hover: (local) n: string

-- Hover and go-to-definition on a non-ASCII class name in an annotation, with
-- the cursor (a byte column) inside the name.
---@type Панель
--           ^ hover: (class) Панель {  def: local
local typed = child

---@param p ДочерняяПанель
--                          ^ hover: (class) ДочерняяПанель {  def: local
local function usesChild(p) return p end

-- Комментарий с текстом: Окно, ширина — 名前 𝔸.
return Панель, w, s, c, n, missing, typed, usesChild
