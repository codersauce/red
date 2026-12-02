local red = require("red")

red.test("the breadcrumb includes the active file", function(t)
    local r =
        t:run { buffers = { { name = "current.rs" } }, defer = { "DocumentSymbols" }, steps = {
            { advance_ms = 100 },
        } }
    assert(red.util.contains(r.calls, "UpdateWindowBar"))
    assert(table.concat(r.screen, "\n"):find("current.rs", 1, true))
end)
