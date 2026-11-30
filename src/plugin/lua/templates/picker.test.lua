local red = require("red")
local buffers = { { name = "first.rs" }, { name = "snow.lua", text = "雪" } }

red.test("opens the filtered buffer", function(t)
    local state = t:run {
        command = "JumpBuffer",
        buffers = buffers,
        steps = { { key = "s" }, { key = "n" }, { key = "Enter" } },
    }
    assert(state.active == "snow.lua", "expected snow.lua, got " .. state.active)
    assert(state.text == "雪")
    assert(state.finished and not state.dialog)
end)

red.test("Escape keeps the current buffer", function(t)
    local state = t:run {
        command = "JumpBuffer",
        buffers = buffers,
        steps = { { key = "Escape" } },
    }
    assert(state.active == "first.rs")
    assert(state.finished and not state.dialog)
end)
