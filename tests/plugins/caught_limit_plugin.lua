-- Catches the instruction-limit error and tries to report anyway.
return {
    code = "test-caught-limit",
    run = function(ctx)
        pcall(function() while true do end end)
        ctx:warn({ start = 0, ["end"] = 1 }, "survived the limit")
    end,
}
