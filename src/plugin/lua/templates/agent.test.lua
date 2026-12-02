local red = require("red")

red.test("counts open buffers", function(t)
    local state = t:run {
        command = "CountBuffers",
        buffers = { { name = "a" }, { name = "b" } },
    }
    assert(state.result == 2)
end)
