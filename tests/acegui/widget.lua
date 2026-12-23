---@diagnostic disable: unused-local, unused-function
-- A widget type written the way AceGUI's own widgets are: the constructor builds
-- a table holding the widget's frame, copies its methods in, and registers it.

local Type, Version = "TestAddonButton", 1
local AceGUI = LibStub("AceGUI-3.0")

---@param button Button
local function skinButton(button) end

local methods = {
    ["OnAcquire"] = function(self)
        self:SetWidth(200)
    end,
    ["SetTitle"] = function(self, title)
        self.title:SetText(title)
    end,
}

local function Constructor()
    local frame = CreateFrame("Button", nil, UIParent)
    local title = frame:CreateFontString(nil, "OVERLAY")
    local widget = {
        frame = frame,
        title = title,
        type = Type,
    }
    for method, func in pairs(methods) do
        widget[method] = func
    end
    -- The registered table is both what the constructor built and a widget.
    local registered = AceGUI:RegisterAsWidget(widget)
    --    ^ hover: (local) registered: {frame: Button, title: FontString, type: string, [string]: fun(self) | fun(self, title)} & AceGUIWidget {
    registered:SetUserData("key", 1)
    registered.title:SetText("Title")
    -- Its frame is still the constructor's button, not the base widget's `Frame`.
    local registeredFrame = registered.frame
    --    ^ hover: (local) registeredFrame: Button {
    skinButton(registered.frame)
    -- And still knows its widget, as AceGUI's frames do.
    local owner = registered.frame.obj
    --    ^ hover: (local) owner: AceGUIWidget
    registered:SetWidth("wide")
    --                  ^ diag: type-mismatch
    return registered
end

-- A container also has the frame its children are anchored to.
local function GroupConstructor()
    local frame = CreateFrame("Frame", nil, UIParent)
    local content = CreateFrame("Frame", nil, frame)
    local widget = {
        frame = frame,
        content = content,
        type = "TestAddonGroup",
    }
    local container = AceGUI:RegisterAsContainer(widget)
    container:SetLayout("Flow")
    container:AddChild(Constructor())
    -- Both frames, plain `Frame`s here, know their widget: `content` as the
    -- container, `frame` as the widget base class that declares it.
    local contentOwner = container.content.obj
    --    ^ hover: (local) contentOwner: AceGUIContainer
    local frameOwner = container.frame.obj
    --    ^ hover: (local) frameOwner: AceGUIWidget
    return container
end

-- AceGUI's dropdown items register the table in place and return it.
local function ItemConstructor()
    local self = {
        frame = CreateFrame("Button", nil, UIParent),
        type = "TestAddonItem",
    }
    AceGUI:RegisterAsWidget(self)
    return self
end

-- A widget table annotated as a plain string-keyed map registers as well.
local function MapConstructor()
    ---@type table<string, any>
    local widget = {
        frame = CreateFrame("Frame", nil, UIParent),
        content = CreateFrame("Frame", nil, UIParent),
        type = "TestAddonMap",
    }
    return AceGUI:RegisterAsContainer(widget)
end

-- Only a table can become a widget.
local function NotATable()
    return AceGUI:RegisterAsWidget("TestAddonBroken")
    --                             ^ diag: generic-constraint-mismatch
end

AceGUI:RegisterWidgetType(Type, Constructor, Version)
AceGUI:RegisterWidgetType("TestAddonGroup", GroupConstructor, 1)
AceGUI:RegisterWidgetType("TestAddonItem", ItemConstructor, 1)
