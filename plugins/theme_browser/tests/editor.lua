local red = require("red")

red.test("Escape dismisses the theme browser", function(t)
    local r = t:run { command = "ThemeBrowser", steps = { { key = "Down" }, { key = "Escape" } } }
    assert(not r.dialog)
end)
