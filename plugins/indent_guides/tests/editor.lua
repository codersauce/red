local red = require("red")

red.test("an indented viewport produces decorations", function(t)
    local r =
        t:run { buffers = { { name = "fn.lua", text = "function hello()\n    return true\nend" } } }
    assert(red.util.contains(r.calls, "SetDecorations"))
end)
