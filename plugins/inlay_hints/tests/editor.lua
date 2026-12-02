local red = require("red")

red.test("the viewport requests fresh hints after debounce", function(t)
    local r = t:run {
        buffers = { { name = "file.rs" } },
        defer = { "InlayHints" },
        steps = { { event = "viewport:changed" }, { advance_ms = 500 } },
    }
    assert(red.util.contains(r.calls, "InlayHints"))
end)
