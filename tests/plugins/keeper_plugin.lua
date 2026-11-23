-- Keeps objects from one run and reports, on the next, whether they still work.
local kept
return {
    code = "test-keeper",
    run = function(ctx)
        if kept then
            local results = {}
            for _, use in ipairs({
                function() return kept.ctx.file_name end,
                function() return kept.ctx:find_locals() end,
                function() return kept.var.name end,
                function() return kept.var:field_reads() end,
                function() kept.ctx:warn({ start = 0, ["end"] = 1 }, "late") end,
            }) do
                results[#results + 1] = tostring((pcall(use)))
            end
            ctx:warn({ start = 0, ["end"] = 1 }, "stale: " .. table.concat(results, " "))
        end
        kept = { ctx = ctx, var = ctx:find_locals()[1] }
    end,
}
