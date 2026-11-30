local red = require("red")

red.test("an active progress token renders its title", function(t)
    local r = t:run {
        steps = { { event = "lsp:progress", payload = {
            token = 4,
            value = { kind = "begin", title = "Indexing" },
        } } },
    }
    assert(red.util.contains(r.calls, "UpdateOverlay"))
    assert(table.concat(r.screen, "\n"):find("Indexing", 1, true))
end)
