-- Frames another file creates under global names, two of one class writing the
-- same field there: each global reads its own frame's fields.
local function RefreshSplitWindows()
    SplitGlobalMainWindow.title:SetText("Main")
    SplitGlobalMainWindow.closeButton:Hide()
    local optionsTitle = SplitGlobalOptionsWindow.title
    --    ^ hover: (local) optionsTitle: string
    local mainTitle = SplitGlobalMainWindow.title
    --    ^ hover: (local) mainTitle: FontString
    SplitGlobalPanel.text:SetText("x")
    local panelCount = SplitGlobalPanel.count
    --    ^ hover: (local) panelCount: number
    return optionsTitle, mainTitle, panelCount
end
RefreshSplitWindows()
