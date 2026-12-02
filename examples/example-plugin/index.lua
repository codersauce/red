local red = require("red")

red.command {
    name = "ExampleCommand",
    title = "Say hello",
    run = function(ctx)
        ctx.ui.message("Hello from the example Lua plugin!")
    end,
}

red.on("editor:ready", function(ctx)
    ctx.log("Example plugin is ready")
end)
