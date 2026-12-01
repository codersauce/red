local red = require("red")

red.test("filtering selects a live buffer", function(t)
    local r = t:run {
        command = "BufferPicker",
        buffers = { { name = "a.txt" }, { name = "find.txt", text = "雪" } },
        steps = { { key = "f" }, { key = "i" }, { key = "Enter" } },
    }
    assert(r.active == "find.txt" and r.text == "雪")
end)
