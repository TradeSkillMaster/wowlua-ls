---@diagnostic disable: unused-function, unused-local
-- Tests for IsObjectType() narrowing via @type-narrows 0 1 on FrameScriptObject

-- ── Then-branch narrowing ────────────────────────────────────────────────────

---@param frame Frame
local function test_then_branch(frame)
    if frame:IsObjectType("Button") then
        local x = frame
        --    ^ hover: (local) x: Button
    end
end

-- ── Early-exit narrowing ─────────────────────────────────────────────────────

---@param frame Frame
local function test_early_exit(frame)
    if not frame:IsObjectType("Button") then return end
    local x = frame
    --    ^ hover: (local) x: Button
end

-- ── And-chain narrowing ──────────────────────────────────────────────────────

---@param frame Frame
local function test_and_chain(frame)
    if frame:IsVisible() and frame:IsObjectType("Button") then
        local x = frame
        --    ^ hover: (local) x: Button
    end
end

-- ── Return type match after narrowing ────────────────────────────────────────

---@param frame Frame
---@return Button|nil
local function test_return_narrowed(frame)
    if frame:IsObjectType("Button") then
        return frame
    end
end

-- ── Param type match after narrowing ─────────────────────────────────────────

---@param btn Button
local function useButton(btn) end

---@param frame Frame
local function test_param_narrowed(frame)
    if frame:IsObjectType("Button") then
        useButton(frame)
    end
end

-- ── Else-branch should NOT narrow ────────────────────────────────────────────

---@param frame Frame
local function test_else_no_narrow(frame)
    if frame:IsObjectType("Button") then
        local x = frame
        --    ^ hover: (local) x: Button
    else
        local y = frame
        --    ^ hover: (local) y: Frame
    end
end

-- ── Non-literal argument: no narrowing ───────────────────────────────────────

---@param frame Frame
---@param typeName string
local function test_non_literal(frame, typeName)
    if frame:IsObjectType(typeName) then
        local x = frame
        --    ^ hover: (local) x: Frame
    end
end

-- ── Unknown class name: graceful degradation ─────────────────────────────────

---@param frame Frame
local function test_unknown_class(frame)
    if frame:IsObjectType("NotARealClass") then
        local x = frame
        --    ^ hover: (local) x: Frame
    end
end

-- ── Non-Button subclass (EditBox) ────────────────────────────────────────────

---@param frame Frame
local function test_editbox_narrow(frame)
    if frame:IsObjectType("EditBox") then
        local x = frame
        --    ^ hover: (local) x: EditBox
    end
end

-- ── Method called with a dot ─────────────────────────────────────────────────
-- `self` is the first argument, and the class name the second.

---@param frame Frame
---@param methods Frame
local function test_dot_call(frame, methods)
    if not methods.IsObjectType(frame, "Button") then return end
    local x = frame
    --    ^ hover: (local) x: Button
    local m = methods
    --    ^ hover: (local) m: Frame
end

-- ── Function read off an untyped table ───────────────────────────────────────
-- `util.IsObjectType` is whatever `util` holds; the widget method only shares
-- its name, so nothing is narrowed.

---@class CountedFrameItem
---@field count number

---@param item CountedFrameItem
local function test_untyped_table_call(util, item)
    if util.IsObjectType(item, "Button") then
        local c = item.count
        --    ^ hover: (local) c: number
    end
end

-- ── Later operands of the same condition ─────────────────────────────────────

---@param frame Frame?
---@param selection Frame?
local function test_later_operand(frame, selection)
    if
        frame and frame:IsVisible()
        and frame:IsObjectType("Button")
        and useButton(frame)
        --            ^ hover: (param) frame: Button
        and (not selection or selection == frame)
    then
        local x = frame
        --    ^ hover: (local) x: Button
    end
    local after = frame
    --    ^ hover: (local) after: Frame?
end

---@param frame Frame
local function test_later_operand_outside_if(frame)
    local a = frame:IsObjectType("Button") and useButton(frame)
    local b = frame:IsObjectType("Button") and frame
    --    ^ hover: (local) b: false | Button
    while frame:IsObjectType("Button") and useButton(frame) do
        useButton(frame)
    end
    local after = frame
    --    ^ hover: (local) after: Frame
    return (frame:IsObjectType("Button")) and useButton(frame)
end

-- The right side of `or` runs only when the left is false.
---@param frame Frame
local function test_later_operand_or(frame)
    local a = not (frame:IsObjectType("EditBox")) or useButton(frame)
    --                                                         ^ diag: type-mismatch
    if not frame:IsObjectType("Button") or useButton(frame) then return end
    local x = frame
    --    ^ hover: (local) x: Button
end

-- A guard that proves nothing for the right side.
---@param frame Frame
local function test_later_operand_no_narrow(frame)
    local a = frame:IsObjectType("Button") or useButton(frame)
    --                                                  ^ diag: type-mismatch
    local b = not frame:IsObjectType("Button") and useButton(frame)
    --                                                       ^ diag: type-mismatch
    local c = frame:IsObjectType("NotARealClass") and useButton(frame)
    --                                                          ^ diag: type-mismatch
end

---@param holder { frame: Frame? }
local function test_later_operand_field(holder)
    local a = holder.frame and holder.frame:IsObjectType("Button") and useButton(holder.frame)
    if holder.frame and holder.frame:IsObjectType("Button") and holder.frame:IsEnabled() then
        useButton(holder.frame)
    end
    local after = holder.frame
    --    ^ hover: (local) after: Frame?
end

-- Members of the narrowed value.
---@param frame Region
local function test_later_operand_members(frame)
    local a = frame:IsObjectType("Button") and frame:IsEnabled()
    --                                               ^ hover: (method) function Button:IsEnabled()\n  -> isEnabled: boolean
end

-- Inside an `if` that already narrowed the same value.
---@param frame Region
---@param holder { frame: Region }
local function test_later_operand_nested(frame, holder)
    if holder.frame:IsObjectType("Frame") then
        local a = holder.frame:IsObjectType("Button") and useButton(holder.frame)
        local b = holder.frame
        --    ^ hover: (local) b: Frame
    end
    if frame:IsObjectType("Frame") then
        local a = frame:IsObjectType("Button") and useButton(frame)
        --                                                   ^ hover: (param) frame: Button
        local b = frame
        --    ^ hover: (local) b: Frame
        if frame:IsObjectType("Button") and useButton(frame) then return end
        local c = frame
        --    ^ hover: (local) c: Frame
    end
end

-- What is already known of the value stays known.

---@class FancyTestButton : Button
---@field fancy number

---@class FancyTestMixin
---@field mixed number

---@class FancyTestFrame : Frame
---@field framed number

---@param button FancyTestButton
---@param mixed Frame & FancyTestMixin
---@param framed FancyTestFrame
---@param either Texture | FancyTestButton
local function test_later_operand_keeps_type(button, mixed, framed, either)
    local a = button:IsObjectType("Button") and button.fancy
    --    ^ hover: (local) a: false | number
    local b = mixed:IsObjectType("Button") and useButton(mixed) and mixed.mixed
    local c = framed:IsObjectType("Button") and useButton(framed) and framed.framed
    local d = either:IsObjectType("Button") and either.fancy
    --    ^ hover: (local) d: false | number
end

-- The body keeps what is already known of the value too.
---@param button FancyTestButton
---@param framed FancyTestFrame
---@param either Texture | FancyTestButton
---@param maybe FancyTestButton?
local function test_body_keeps_type(button, framed, either, maybe)
    if button:IsObjectType("Button") then
        local a = button.fancy
        --    ^ hover: (local) a: number
        useButton(button)
    end
    if button:IsObjectType("Frame") then
        local a = button.fancy
        --    ^ hover: (local) a: number
    end
    if framed:IsObjectType("Button") then
        local a = framed.framed
        --    ^ hover: (local) a: number
        useButton(framed)
    end
    if either:GetObjectType() == "Button" then
        local a = either.fancy
        --    ^ hover: (local) a: number
    end
    if maybe and maybe:IsObjectType("Button") then
        local a = maybe.fancy
        --    ^ hover: (local) a: number
    end
    if not button:IsObjectType("Button") then return end
    local after = button.fancy
    --    ^ hover: (local) after: number
end

---@param button FancyTestButton
local function test_assert_keeps_type(button)
    assert(button:IsObjectType("Button"))
    local a = button.fancy
    --    ^ hover: (local) a: number
end

-- A value nothing else types is what the guard says.
local function test_body_untyped(frame)
    if frame:IsObjectType("Button") then
        local x = frame
        --    ^ hover: (local) x: Button
        local enabled = frame:IsEnabled()
        --    ^ hover: (local) enabled: boolean
    end
    local made = UnknownTestGlobal()
    --           ^ diag: undefined-global
    if made:IsObjectType("Button") then
        local x = made
        --    ^ hover: (local) x: Button
    end
end

-- A guard keeps what earlier guards on the same field proved.

---@class TestRegionHolder
---@field region Region
---@field button FancyTestButton

---@param holder TestRegionHolder
local function test_field_guards_combine(holder)
    if holder.region:IsObjectType("FancyTestButton") then
        local a = holder.region:IsObjectType("Frame") and holder.region.fancy
        --    ^ hover: (local) a: false | number
        if holder.region:IsObjectType("Button") then
            local b = holder.region.fancy
            --    ^ hover: (local) b: number
        end
    end
    local c = holder.region:IsObjectType("Button") and holder.region:IsObjectType("Frame") and useButton(holder.region)
    if not holder.region:IsObjectType("Button") then return end
    local d = holder.region:IsObjectType("Frame") and holder.region:IsEnabled()
    --                                                              ^ def: external
end

-- Go-to-definition and hover on a guarded field's members.
---@param holder TestRegionHolder
local function test_field_members(holder)
    local a = holder.region:IsObjectType("Button") and holder.region:IsEnabled()
    --                                                               ^ hover: (method) function Button:IsEnabled()\n  -> isEnabled: boolean  def: external
    if holder.button:IsObjectType("Button") then
        local b = holder.button.fancy
        --                      ^ hover: (field) fancy: number  def: local
    end
end

-- With a `type()` guard on the same value.
---@param button FancyTestButton
local function test_with_type_guard(button)
    if type(button) == "table" and button:IsObjectType("Button") then
        local a = button.fancy
        --    ^ hover: (local) a: number
    end
    if type(button) == "table" then
        if button:IsObjectType("Button") then
            local a = button.fancy
            --    ^ hover: (local) a: number
        end
    end
end

-- A frame class guarded as another widget has that widget's members, typed as
-- the widget types them, and is still checked.
---@param framed FancyTestFrame
local function test_sibling_class(framed)
    if framed:IsObjectType("Button") then
        framed:SetScript("OnClick", function(_, mouseButton)
            local b = mouseButton
            --    ^ hover: (local) b: string
        end)
        framed:SetEnabeld(true)
        --     ^ diag: undefined-field
        local a = framed.framed
    end
    if framed and framed:IsObjectType("Button") and framed:SetEnabeld(true) then return end
    --                                                     ^ diag: undefined-field
end

-- What a guard says of an untyped value types what is derived from it.
local function test_untyped_derived(frame)
    if frame:IsObjectType("Button") then
        local map = {}
        map[frame:GetName()] = 1
        for key in pairs(map) do
            local k = key
            --    ^ hover: (local) k: string
        end
        frame:SetScript("OnClick", function(_, mouseButton)
            local b = mouseButton
            --    ^ hover: (local) b: string
        end)
    end
end

-- Being equal to a frame proves a frame, not that it has nothing of its own.
---@param button FancyTestButton
local function takesFancy(button) return button.fancy end

---@param fancy FancyTestButton
local function test_equal_to_frame(rows, fancy)
    local owner = GameTooltip:GetOwner()
    for _, row in ipairs(rows) do
        if row == owner then row:ShowMyTooltip() end
    end
    if fancy == owner then
        takesFancy(fancy)
        local a = fancy.fancy
        --    ^ hover: (local) a: number
    end
end
