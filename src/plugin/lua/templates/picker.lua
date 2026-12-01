local red = require("red")

red.command {
    name = "JumpBuffer",
    title = "Jump to an open buffer",
    run = function(ctx)
        local buffers, err = ctx.buffers.list()
        if buffers == nil then
            return nil, err
        end

        local chosen, pick_err = ctx.ui.pick(buffers, { title = "Buffers", label = "name" })
        if chosen == nil then
            return nil, pick_err
        end
        ctx.buffers.open(chosen.id)
    end,
}
