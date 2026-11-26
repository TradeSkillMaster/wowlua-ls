---@diagnostic disable: unused-local
-- A frame a function body creates by name, which writes a member through its
-- local that another file clears: the writer reads its own writes (the other
-- file's lone `nil` says nothing), the clearing file what this one writes.
local function CreateBindingFrame(command)
    local frame = CreateFrame("Button", "LedgerBindingFrame", UIParent)
    frame:SetScript("OnShow", function()
        frame.selected = tostring(command)
    end)
    local selected = frame.selected
--        ^ hover: (local) selected: string
end
