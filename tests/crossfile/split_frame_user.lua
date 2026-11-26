-- A field another file's class declares as `Frame`, assigned a frame of this file
-- that shares a field with another frame here, reads that frame: its own writes
-- of the shared field, and its template's members (the template here unknown:
-- `Frame & any`), not the bare declared class.

---@param host SplitTickHost
local function SetupHost(host)
    local ticker = CreateFrame("Frame", nil, nil, BackdropTemplateMixin and "BackdropTemplate")
    host.ticker = ticker
    ticker.splitThrottle = 1
    local label = CreateFrame("Frame")
    host.label = label
    label.splitThrottle = "soon"
end

local function OtherFrame()
    local idle = CreateFrame("Frame")
    idle.splitThrottle = false
end

---@param host SplitTickHost
local function ReadHost(host)
    local throttle = host.ticker.splitThrottle
    --    ^ hover: (local) throttle: number
    local labelThrottle = host.label.splitThrottle
    --    ^ hover: (local) labelThrottle: string
    -- A member the template may add stays unchecked on the templated frame.
    local fromTemplate = host.ticker.notWrittenHere
    return throttle, labelThrottle, fromTemplate
end
