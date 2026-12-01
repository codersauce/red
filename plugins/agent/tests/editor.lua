local red = require("red")

red.test("history displays attributed edits in a workspace", function(t)
    local r = t:run { command = "AgentHistory" }
    assert(red.util.contains(r.calls, "EditHistory"))
    assert(table.concat(r.screen, "\n"):find("Edit history", 1, true))
end)
