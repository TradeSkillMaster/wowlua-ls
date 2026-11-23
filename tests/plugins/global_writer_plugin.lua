-- Sets a global at load; reports what it sees in it.
SHARED = "writer"
return {
    code = "test-global-writer",
    run = function(ctx)
        ctx:warn({ start = 0, ["end"] = 1 }, "writer sees " .. tostring(SHARED))
    end,
}
