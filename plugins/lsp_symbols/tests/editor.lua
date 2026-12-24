local red = require("red")

red.test("a workspace symbol picker closes while a request is in flight", function(t)
    local r =
        t:run { command = "LspWorkspaceSymbols", defer = { "WorkspaceSymbols" }, steps = {
            { key = "Escape" },
        } }
    assert(not r.dialog and red.util.contains(r.calls, "OpenPicker"))
end)

red.test("a document symbol picker opens before the reply and closes on Escape", function(t)
    local r =
        t:run { command = "LspDocumentSymbols", defer = { "DocumentSymbols" }, steps = {
            { key = "d" },
            { key = "Escape" },
        } }
    assert(not r.dialog and red.util.contains(r.calls, "OpenPicker"))
end)
