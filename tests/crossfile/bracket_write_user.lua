---@diagnostic disable: unused-local, empty-block
-- Cross-file test: bracket writes don't override field type to boolean
local _, ns = ...

-- The field is the table it is built with, holding the booleans written into it
local idx = ns.currIndexes
--    ^ hover: (local) idx: boolean[]

-- pairs() should work without generic-constraint-mismatch
for k, v in pairs(ns.currIndexes) do
end
