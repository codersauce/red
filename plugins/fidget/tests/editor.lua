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

red.test("reports still render after scalar progress values", function(t)
    local function progress(value)
        return { event = "lsp:progress", payload = { token = 4, value = value } }
    end
    local r = t:run {
        steps = {
            progress({ kind = "begin", title = "Indexing" }),
            progress(42),
            progress(false),
            progress("partial"),
            progress(red.json.null),
            progress({ kind = "report", message = "Reading files" }),
        },
    }
    assert(table.concat(r.screen, "\n"):find("Reading files Indexing", 1, true))
end)
