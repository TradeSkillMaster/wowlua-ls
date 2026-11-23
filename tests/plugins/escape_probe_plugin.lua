-- Reports every escape route from the sandbox it can reach.
return {
    code = "test-escape-probe",
    run = function(ctx)
        local reached = {}
        local function probe(name, get)
            local ok, value = pcall(get)
            if ok and value ~= nil then
                reached[#reached + 1] = name
            end
        end
        probe("package", function() return package.loaded.io end)
        probe("io", function() return io end)
        probe("os", function() return os end)
        probe("debug", function() return debug end)
        probe("require", function() return require end)
        probe("module", function() return module end)
        probe("loadstring", function() return loadstring end)
        probe("load", function() return load end)
        probe("dofile", function() return dofile end)
        probe("getfenv", function() return getfenv(0) end)
        probe("setfenv", function() return setfenv end)
        probe("newproxy", function() return newproxy end)
        probe("coroutine", function() return coroutine end)
        probe("string.dump", function() return string.dump end)
        probe("method dump", function() return ("").dump end)
        ctx:warn({ start = 0, ["end"] = 1 }, "reached: " .. table.concat(reached, ","))
    end,
}
