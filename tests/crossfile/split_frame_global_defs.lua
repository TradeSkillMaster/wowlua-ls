-- Two frames of one class created under global names, writing a field each:
-- every frame keeps its own fields for the files reading it by its global.
local splitMain = CreateFrame("Frame", "SplitGlobalMainWindow", UIParent)
splitMain.title = splitMain:CreateFontString(nil, "OVERLAY", "GameFontNormal")
splitMain.closeButton = CreateFrame("Button", nil, splitMain, "UIPanelCloseButton")
local splitOptions = CreateFrame("Frame", "SplitGlobalOptionsWindow", UIParent)
splitOptions.title = "Options"

-- A frame assigned to a global, beside another frame writing the same field.
local splitPanel = CreateFrame("Frame")
splitPanel.text = splitPanel:CreateFontString()
splitPanel.count = 1
SplitGlobalPanel = splitPanel
local splitOther = CreateFrame("Frame")
splitOther.text = "x"
