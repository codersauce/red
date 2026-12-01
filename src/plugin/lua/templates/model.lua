local red = require("red")

-- New invocations supersede old suggestions. Red owns the provider and credentials.
red.command {
    name = "SuggestMessage",
    title = "Suggest a commit message",
    args = { diff = "string" },
    run = function(ctx, args)
        return ctx.tasks.latest("draft", function()
            local cwd, cwd_err = ctx.config.get("cwd")
            if not cwd then
                return nil, cwd_err
            end
            local draft, err = ctx.agent.generate_commit_message(cwd, {
                branch = "",
                recent_commits = "",
                staged_diff = args.diff,
            })
            if not draft then
                return nil, err
            end
            if draft.error and draft.error ~= "" then
                ctx.ui.warn(draft.error)
                return
            end
            return ctx.ui.input { title = "Review suggestion", initial = draft.message }
        end)
    end,
}
