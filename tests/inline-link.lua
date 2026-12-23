---@diagnostic disable: unused-function, unused-local, create-global, missing-return, shadowed-local
-- `{@link Name}` in doc text: hover and go-to-definition on the name in the
-- comment, and the text a hover shows for it. Requires: --with-stubs

---@alias LinkMode "fast"|"small"

---Reads and writes {@link LinkMode} data.
---@class LinkCodec
---@field level number How hard to compress, see {@link LinkMode}.
---                                                       ^ hover: (alias) LinkMode = "fast" | "small"  def: local
---@field done fun(ok: boolean) Set by {@link LinkCodec:Encode}.
local LinkCodec = {}

---Encodes, unlike {@link LinkCodec.level} or {@link CreateFrame}.
---@param str string for example {@link LinkMode} or {@link Frame:SetPoint}
--                                        ^ hover: (alias) LinkMode = "fast" | "small"  def: local
---@param mode LinkMode # {@link Frame:SetPoint(point)} too
--                                      ^ hover: (method) function Frame:SetPoint(  def: external
---@return string {@link LinkMode}
--                         ^ hover: (alias) LinkMode = "fast" | "small"  def: local
---@return number # {@link LinkCodec.level}
--                                    ^ hover: (field) level: number  doc: see LinkMode.  def: local
---@return Frame # {@link LinkCodec.level} on a {@link CreateFrame}
--                            ^ hover: (class) LinkCodec {  doc: Reads and writes LinkMode data.  def: local
function LinkCodec:Encode(str, mode)
    return str .. mode, 1, UIParent
    --     ^ hover: (param) str: string  doc: for example LinkMode or Frame:SetPoint
end

---@deprecated Use {@link LinkCodec:Encode} instead.
--                                  ^ hover: (method) function LinkCodec:Encode(  def: local
local function oldEncode() end

oldEncode()
-- ^ hover: (local) function oldEncode()  doc: **Deprecated.** Use LinkCodec:Encode instead.  diag: deprecated ~Use LinkCodec:Encode instead.

LinkCodec:Encode("", "fast")
--        ^ hover: (method) function LinkCodec:Encode(  doc: `str` — for example LinkMode or Frame:SetPoint
LinkCodec:Encode("", "fast")
--        ^ doc: `mode` — Frame:SetPoint(point) too
print(LinkCodec.level)
--              ^ hover: (field) level: number  doc: How hard to compress, see LinkMode.
print(LinkCodec)
--    ^ hover: (local) LinkCodec: LinkCodec {\n  level: number, -- How hard to compress, see LinkMode.\n  done: fun(ok: boolean), -- Set by LinkCodec:Encode.\n  Encode: fun(self: LinkCodec, str: string, mode: LinkMode): string, number, Frame\n}

---@param ... string names for {@link LinkMode}
---@return (true, string) # a {@link LinkMode}
---| (false, nil) @ none
local function linkCases(...)
    --                   ^ hover: (param) ...: string  doc: names for LinkMode
    print(...)
    --    ^ doc: names for LinkMode
    return false, nil
end

linkCases()
-- ^ hover: (local) function linkCases(...: string)\n  -> boolean, string?\n  cases:\n    (true, string)  -- a LinkMode\n    (false, nil)    -- none

-- A function's doc names its own parameters before a variable outside it.
local linkSize = "big"
---@param linkSize number at most {@link linkBox.level}
--                                                ^ hover: (field) level: number  def: local
---@param linkBox LinkCodec
---@param by number added to {@link linkSize}
--                                    ^ hover: (param) linkSize: number  def: local
local function linkGrow(linkSize, linkBox, by) end
---@param linkSize number at most {@link linkSize}
--                                         ^ hover: (param) linkSize: number  def: local
local linkShrink = function(linkSize) end
local linkHandlers = {
    ---@param linkSize boolean unlike {@link linkSize}
    --                                         ^ hover: (param) linkSize: boolean  def: local
    grow = function(linkSize) end,
}
---@type number a {@link linkSize}
--                         ^ hover: (local) linkSize: string  def: local
local linkWidth = tonumber(linkSize)

-- A comment beside code sees the locals there.
local function outer(linkParam)
    local linkInner = 1 -- Added to {@link linkParam}.
    --                                      ^ hover: (param) linkParam: ?  def: local
    print(linkInner) -- Shows {@link linkInner}.
    --                                  ^ hover: (local) linkInner: number  def: local
    return linkInner, linkParam
end

---@see CreateFrame or {@link LinkMode}
--                             ^ hover: (alias) LinkMode = "fast" | "small"  def: local
---@see CreateFrame or {@link LinkMode}
--      ^ hover: (global) function CreateFrame(  def: external
local function seen() end

-- Nothing to go to: a name nothing declares, a URL, the text around a link, a
-- link inside code, and braces that aren't one.

---@param a number {@link NoSuchName}, `{@link CreateFrame}` and {@link CreateFrame now}
--                           ^ hover: <missing>  def: None
---@param b number {@link NoSuchName}, `{@link CreateFrame}` and {@link CreateFrame now}
--                                                ^ hover: <missing>  def: None
---@param c number {@link NoSuchName}, `{@link CreateFrame}` and {@link CreateFrame now}
--                                                                        ^ hover: <missing>  def: None
---@param d number at {@link https://example.com/CreateFrame} for CreateFrame
--                                                  ^ hover: <missing>  def: None
---@param e number at {@link https://example.com/CreateFrame} for CreateFrame
--                                                                    ^ hover: <missing>  def: None
local function nothing(a, b, c, d, e) return a end
--                     ^ doc: NoSuchName, `{@link CreateFrame}` and {@link CreateFrame now}

nothing(1, 1, 1, 1, 1)
-- ^ doc: at https://example.com/CreateFrame for CreateFrame
