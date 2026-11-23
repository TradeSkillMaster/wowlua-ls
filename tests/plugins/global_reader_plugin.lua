-- Reports whether another plugin's global is visible.
return {
    code = "test-global-reader",
    run = function(ctx)
        ctx:warn({ start = 0, ["end"] = 1 }, "reader sees " .. tostring(SHARED))
    end,
}
