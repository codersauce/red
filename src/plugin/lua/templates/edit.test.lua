local red = require("red")
local case = { command = "MarkDocument", buffers = { { name = "doc.md", text = "雪" } } }
red.test("inserts a mark and can undo the transaction", function(t)
    assert(t:run(case).text == "✓ 雪")
    case.steps = { { command = "UnmarkDocument" } }
    assert(t:run(case).text == "雪")
end)
