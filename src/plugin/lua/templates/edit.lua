local red = require("red")
local previous

red.command {
    name = "MarkDocument",
    title = "Mark the current document",
    run = function(ctx)
        local snapshot, err = ctx.documents.snapshot()
        if snapshot == nil then
            return nil, err
        end

        local start = { line = 0, character = 0 }
        local doc = snapshot.document
        local applied, apply_err = ctx.documents.apply {
            path = doc.path,
            expected_revision = doc.revision,
            label = "Mark document",
            edits = {
                { range = { start = start, ["end"] = start }, expected_text = "", text = "✓ " },
            },
        }
        if applied == nil then
            return nil, apply_err
        end
        previous = { path = doc.path, transaction_id = applied.transaction_id }
    end,
}

red.command {
    name = "UnmarkDocument",
    title = "Undo the last mark",
    run = function(ctx)
        if previous then
            local result, err = ctx.documents.undo(previous)
            if result == nil then
                return nil, err
            end
            previous = nil
        end
    end,
}
