local red = require("red")
local active

red.command {
    name = "GitVersion",
    title = "Show Git version",
    run = function(ctx)
        if active then
            active:stop()
        end
        active = ctx.process.stream(
            { command = "git", args = { "--version" } },
            function(red, event)
                if not active or active.id ~= event.process_id then
                    return
                end
                if event.type == "stdout" then
                    red.ui.message(event.line)
                elseif event.type == "error" then
                    red.ui.warn(event.message)
                elseif event.type == "exit" then
                    active = nil
                end
            end
        )
    end,
}
