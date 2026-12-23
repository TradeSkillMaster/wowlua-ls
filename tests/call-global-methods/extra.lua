-- A file that only adds to the frame another one creates.
---@param count number
function CallFrame:Extra(count)
    self:Show()
    self:Refresh(true)
    self:Refresh(count)
--               ^ diag: type-mismatch
end
