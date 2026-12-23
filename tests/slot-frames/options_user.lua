---@diagnostic disable: unused-local
local f = LedgerOptionsPanel
f:LoadAndShow(5)
-- ^ hover: (method) function LedgerOptionsFrame:LoadAndShow(sub: Frame)  def: external
--            ^ diag: type-mismatch
f:SetCollapsed(true)
-- ^ hover: (method) function LedgerOptionsPanel:SetCollapsed(collapsed)  def: external
