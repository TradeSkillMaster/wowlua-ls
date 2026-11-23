-- Emits more, and longer, diagnostics than a run may.
return {
    code = "test-flood",
    run = function(ctx)
        local message = ("m"):rep(5000)
        for _ = 1, 1500 do
            ctx:warn({ start = 0, ["end"] = 1 }, message)
        end
    end,
}
