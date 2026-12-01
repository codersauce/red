local red = require("red")

red.test("only ordinary motion clears a search", function(t)
    local steps = {
        { event = "search:highlighted" },
        { event = "cursor:moved", payload = { mode = "Normal", cause = "FindNext" } },
    }
    assert(not red.util.contains(t:run({ steps = steps }).calls, "ClearSearchHighlight"))
    steps[3] = { event = "cursor:moved", payload = { mode = "Normal", cause = "MoveDown" } }
    assert(red.util.contains(t:run({ steps = steps }).calls, "ClearSearchHighlight"))
end)
