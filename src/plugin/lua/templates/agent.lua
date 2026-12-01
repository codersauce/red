local red = require("red")

red.command {
    name = "CountBuffers",
    title = "Count open buffers",
    description = "Count the editor's open buffers, optionally limiting the count to dirty buffers.",
    args = { dirty = "boolean?" },
    result = "integer",
    agent = true,
    run = function(ctx, args)
        local count = 0
        for _, buffer in ipairs(ctx.snapshot.info().buffers) do
            if not args.dirty or buffer.dirty then
                count = count + 1
            end
        end
        return count
    end,
}
