-- The fields defs.lua writes as later values of a call, read in another file.
local _, ns = ...

print(ns.lowest, ns.highest)
--       ^ hover: (field) lowest: number
--                  ^ hover: (field) highest: number
---@param report Report
local function read(report) return report.size, report.spare end
--                                        ^ hover: (field) size: number
--                                                     ^ hover: (field) spare: string?
print(read)
