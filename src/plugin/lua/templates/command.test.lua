local red = require("red")

red.test("greets by name", function(t)
    local state = t:run { command = "SayHello", args = { name = "Lua" } }
    assert(state.result == "Hello, Lua")
    assert(table.concat(state.screen, "\n"):find(state.result, 1, true))
end)
