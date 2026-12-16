local red = require("red")

local function launches(t, events)
    local steps = red.array()
    for _, event in ipairs(events) do
        table.insert(steps, { event = event, payload = { document_id = 1 } })
    end
    table.insert(steps, { advance_ms = 250 })
    local result = t:run {
        buffers = { { name = "example.rs" } },
        defer = { "GetConfig" },
        processes = { "git" },
        steps = steps,
    }
    local count = 0
    for _, call in ipairs(result.calls) do
        if call == "SpawnProcess" then
            count = count + 1
        end
    end
    return count
end

red.test("only disk changes schedule a status scan while typing", function(t)
    local idle = launches(t, {})
    assert(launches(t, { "buffer:changed", "buffer:changed" }) == idle)
    for _, event in ipairs({ "file:saved", "file:reloaded", "file:external_change" }) do
        assert(launches(t, { event, event }) == idle + 1, event)
    end
end)
