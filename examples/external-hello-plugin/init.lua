local red = require("red")
local id = "external-hello"

red.command {
    name = "HelloPanel",
    title = "Open external hello panel",
    category = "Examples",
    run = function(ctx)
        ctx.ui.create_text_panel(id, {
            side = "right",
            width = 36,
            title = "EXTERNAL PLUGIN",
            header_actions = { { id = "close", label = "Close", compact_label = "×" } },
        })
        ctx.ui.update_text_panel(id, {
            {
                id = "hello",
                kind = "text",
                format = "markdown",
                text = "# Hello from a package\n\nLoaded on first use.",
            },
        })
        ctx.ui.focus_panel(id)
    end,
}

red.on("panel:event:" .. id, function(ctx, event)
    if event.action == "close" then
        ctx.ui.close_panel(id)
    end
end)
