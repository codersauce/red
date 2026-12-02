-- Retain highlights during search navigation. The next ordinary motion or
-- switch to Insert ends the highlight.
local red = require("red")
local highlighted = false
local searches = {
    CommitSearch = true,
    FindNext = true,
    FindPrevious = true,
    RepeatSearch = true,
    RepeatSearchOpposite = true,
    SearchWordUnderCursor = true,
}

local function clear(ctx)
    if highlighted then
        highlighted = false
        ctx.editor.clear_search_highlight()
    end
end

red.on("search:highlighted", function()
    highlighted = true
end)
red.on("search:cleared", function()
    highlighted = false
end)
red.on("mode:changed", function(ctx, event)
    if event.to == "Insert" then
        clear(ctx)
    end
end)
red.on("cursor:moved", function(ctx, event)
    if event.mode == "Normal" and not searches[event.cause] then
        clear(ctx)
    end
end)
