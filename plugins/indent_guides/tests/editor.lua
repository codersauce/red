local red = require("red")

red.test("an indented viewport produces decorations", function(t)
    local r =
        t:run { buffers = { { name = "fn.lua", text = "function hello()\n    return true\nend" } } }
    assert(red.util.contains(r.calls, "SetDecorations"))
end)

red.test("column changes reuse the scope until the viewport changes", function(t)
    local function reads(steps)
        local r = t:run {
            buffers = { { name = "fn.lua", text = "function hello()\n    return true\nend" } },
            steps = steps,
        }
        local count = 0
        for _, name in ipairs(r.calls) do
            if name == "viewport_layout" then
                count = count + 1
            end
        end
        return count
    end
    local same = { event = "cursor:moved", payload = { from = { x = 0, y = 0 }, x = 1, y = 0 } }
    local next_line = { event = "cursor:moved", payload = { from = { x = 1, y = 0 }, x = 1, y = 1 } }
    local initial = reads(nil)
    assert(initial > 0)
    assert(reads({ same }) == initial)
    assert(reads({ same, next_line }) == initial + 1)
    assert(reads({ { event = "buffer:changed" }, same }) == initial + 1)
    assert(reads({ same, { event = "viewport:changed" } }) == initial + 1)
end)
