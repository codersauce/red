local red = require("red")

red.command {
    name = "SayHello",
    title = "Say hello",
    args = { name = "string?" },
    result = "string",
    run = function(ctx, args)
        local greeting = "Hello, " .. (args.name or "world")
        ctx.ui.message(greeting)
        return greeting
    end,
}
