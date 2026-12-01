local red = require("red")

red.test("shows a line from the process", function(t)
    local result = t:run {
        command = "GitVersion",
        processes = { "git" },
        steps = {
            { process = "git", value = { type = "stdout", line = "fixture git" } },
            { process = "git", value = { type = "exit", code = 0 } },
        },
    }
    assert(table.concat(result.screen, "\n"):find("fixture git", 1, true))
end)
