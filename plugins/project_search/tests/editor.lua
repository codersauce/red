local red = require("red")

red.test("cancelling the search preserves the buffer", function(t)
    local r = t:run {
        command = "ProjectSearch",
        buffers = { { name = "file.txt" } },
        steps = { { key = "a" }, { key = "Escape" }, { advance_ms = 200 } },
    }
    assert(r.active == "file.txt" and not r.dialog)
    assert(not red.util.contains(r.calls, "SearchWorkspaceContent"))
end)
