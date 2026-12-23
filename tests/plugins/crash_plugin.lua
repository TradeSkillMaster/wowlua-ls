-- Exhausts mlua's reference slots, which fails the call that needed them.
return {
    code = "test-crash",
    run = function(ctx)
        local t = {}
        for i = 1, 7999 do t[i] = {} end
        pcall(function() print(unpack(t)) end)
        ctx:warn({ start = 0, ["end"] = 1 }, "survived")
    end,
}
