local red = require("red")

red.on("cursor:moved", function(ctx, event)
    ctx.time.debounce("cursor", 40, function()
        ctx.ui.message("Cursor mode " .. event.mode)
    end)
end)
