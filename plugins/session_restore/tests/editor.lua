local red = require("red")

red.test("explicit startup files take priority over saved state", function(t)
    local r = t:run {
        defer = { "GetConfig" },
        steps = { { reply = "GetConfig", value = { value = false } }, {
            reply = "GetConfig",
            value = { value = 2 },
        } },
    }
    assert(not red.util.contains(r.calls, "GetStorage"))
end)
