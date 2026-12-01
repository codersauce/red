local red = require("red")

red.command {
    name = "ThemeBrowser",
    title = "Browse themes",
    category = "View",
    description = "Preview and select an editor theme",
    aliases = { "colorscheme", "theme" },
    scope = "global",
    run = function(ctx)
        ctx.ui.theme_browser()
    end,
}
