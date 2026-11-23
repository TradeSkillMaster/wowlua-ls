-- Totals what the per-variable queries report across every file-scope table.
return {
    code = "test-var-census",
    run = function(ctx)
        local vars, reads, writes, calls, defs, comparisons = 0, 0, 0, 0, 0, 0
        for _, var in ipairs(ctx:find_locals({ init = "table" })) do
            vars = vars + 1
            reads = reads + #var:field_reads()
            writes = writes + #var:field_writes()
            calls = calls + #var:method_calls()
            for _, def in ipairs(var:method_defs()) do
                defs = defs + 1
                for _, param in ipairs(def:params()) do
                    comparisons = comparisons + #param:comparisons()
                end
            end
        end
        ctx:hint({ start = 0, ["end"] = 1 }, string.format(
            "vars=%d reads=%d writes=%d calls=%d defs=%d comparisons=%d",
            vars, reads, writes, calls, defs, comparisons))
    end,
}
