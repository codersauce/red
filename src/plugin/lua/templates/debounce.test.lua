local red = require("red")

red.test("only the latest cursor event reaches the editor", function(t)
    local state = t:run {
        steps = {
            { event = "cursor:moved", payload = { mode = "Insert" } },
            { advance_ms = 10 },
            { event = "cursor:moved", payload = { mode = "Normal" } },
            { advance_ms = 40 },
        },
    }
    local count = 0
    for _, name in ipairs(state.calls) do
        if name == "Print" then
            count = count + 1
        end
    end
    assert(count == 1 and state.timers == 0)
end)
