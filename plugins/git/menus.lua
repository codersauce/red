local red = require("red")
local util = red.util
local M = require("controller")

function M.help_menu()
    red.ui.open_picker("Git keys", {
        { id = "s", label = "s stage", kind = "Staged" },
        { id = "u", label = "u unstage", kind = "Action" },
        { id = "x", label = "x discard", kind = "Destructive" },
        { id = "focus", label = "Tab / Ctrl-w w switch Files and Diff", kind = "Action" },
        { id = "direction", label = "Ctrl-w h / l focus Files or Diff", kind = "Action" },
        { id = "scroll", label = "Ctrl-u/d half page · Ctrl-b/f full page", kind = "Action" },
        { id = "hunks", label = "[h / ]h previous or next hunk", kind = "Action" },
        { id = "wrap", label = "W toggle diff wrapping", kind = "Action" },
        { id = "highlights", label = "H toggle line / smart word highlights", kind = "Action" },
        { id = "select", label = "v select diff lines", kind = "Action" },
        { id = "range", label = ":GitDiff range · v split columns · p preview side", kind = "Action" },
        { id = "partial", label = "s/u/x line or range · S/U/X hunk", kind = "Staged" },
        { id = "c", label = "c commit", kind = "GitCommit" },
        { id = "f", label = "f fetch", kind = "Action" },
        { id = "p", label = "p push", kind = "Action" },
        { id = "P", label = "P pull --ff-only", kind = "Action" },
        { id = "y", label = "y safe sync", kind = "Success" },
        { id = "$", label = "$ command log", kind = "GitCommit" },
        { id = "q", label = "q close", kind = "Close" },
    }, {}, { selected = M.help_selected })
end

function M.command_log()
    local items = red.array()
    for _, line in ipairs(red.state.command_log) do
        table.insert(items, {
            id = "command:" .. #items,
            label = line,
            kind = "GitCommit",
            data = { menu_kind = "command-log" },
        })
    end
    table.insert(items, { id = "Close", label = "Close", kind = "Close" })
    M.open_items("Git command log", items)
end

function M.help_selected(item) end

function M.git_choice_kind(choice)
    if choice == "Cancel" or choice == "Close" then
        return "Cancel"
    end
    if
        choice == "Delete"
        or choice == "Remove"
        or choice == "Drop"
        or choice == "Abort"
        or choice == "Discard"
        or choice == "Prune"
    then
        return "Destructive"
    end
    if choice == "Continue" or choice == "Proceed" then
        return "Proceed"
    end
    if util.starts_with(choice, "Create") or util.starts_with(choice, "Add") then
        return "Created"
    end
    return "Action"
end

function M.git_entity_kind(kind)
    if util.starts_with(kind, "branches") then
        return "GitBranch"
    end
    if util.starts_with(kind, "tags") then
        return "GitTag"
    end
    if util.starts_with(kind, "stashes") then
        return "GitStash"
    end
    if util.starts_with(kind, "remotes") then
        return "GitRemote"
    end
    if util.starts_with(kind, "worktrees") then
        return "GitWorktree"
    end
    return "Action"
end

function M.open_choices(kind, title, choices)
    local items = red.array()
    for _, choice in ipairs(choices) do
        table.insert(items, {
            id = choice,
            label = choice,
            kind = M.git_choice_kind(choice),
            data = { menu_kind = kind, value = choice },
        })
    end
    M.open_menu_picker(title, items, "")
end

function M.open_items(title, items)
    M.open_menu_picker(title, items, "Filter")
end

function M.open_name_first_items(title, items)
    red.ui.open_picker(
        title,
        items,
        { placeholder = "Filter", item_layout = "label_first" },
        { selected = M.menu_selected }
    )
end

function M.open_menu_picker(title, items, placeholder)
    red.ui.open_picker(title, items, { placeholder = placeholder }, { selected = M.menu_selected })
end

function M.prompt_item(kind, query)
    return {
        id = "submit",
        label = "Submit",
        kind = "Proceed",
        data = { prompt_kind = kind, query = query },
    }
end

function M.open_prompt(kind, title, initial)
    red.state.prompt_kind = kind
    local handle = red.ui.open_picker(
        title,
        { M.prompt_item(kind, initial) },
        { external_filter = true, initial_query = initial, placeholder = title },
        {
            query = M.prompt_query_changed,
            selected = M.prompt_submitted,
            cancelled = M.prompt_cancelled,
        }
    )
    red.state.prompt_picker = handle
end

function M.prompt_query_changed(query)
    if util.present(red.state.prompt_picker) then
        local handle = red.state.prompt_picker
        local kind = util.text(red.state.prompt_kind)
        red.ui.update_picker_items(handle, { M.prompt_item(kind, query) })
    end
end

function M.prompt_cancelled(event)
    red.state.prompt_picker = nil
end

function M.prompt_submitted(item)
    red.state.prompt_picker = nil
    local kind = util.text(util.get(item, "data", "prompt_kind"), "")
    local query = red.text.trim(util.text(util.get(item, "data", "query"), ""))
    if query == "" and kind ~= "worktree-add-branch" then
        return
    end
    if kind == "branch-create" then
        M.run_simple_git { "switch", "-c", query }
    elseif kind == "branch-rename" then
        M.run_simple_git { "branch", "-m", query }
    elseif kind == "tag-create" then
        M.run_simple_git { "tag", query }
    elseif kind == "log-branch-create" then
        M.run_simple_git { "branch", query, util.text(red.state.log_oid) }
    elseif kind == "log-tag-create" then
        M.run_simple_git { "tag", query, util.text(red.state.log_oid) }
    elseif kind == "tag-annotated-name" then
        red.state.tag_name = query
        M.open_prompt("tag-annotated-message", "Tag message", query)
    elseif kind == "tag-annotated-message" then
        M.run_simple_git { "tag", "-a", util.text(red.state.tag_name), "-m", query }
    elseif kind == "stash-push" then
        M.run_simple_git { "stash", "push", "-m", query }
    elseif kind == "remote-add-name" then
        red.state.remote_name = query
        M.open_prompt("remote-add-url", "Remote URL", "")
    elseif kind == "remote-add-url" then
        M.run_simple_git { "remote", "add", util.text(red.state.remote_name, "origin"), query }
    elseif kind == "remote-rename-new" then
        M.run_simple_git { "remote", "rename", util.text(red.state.remote_old), query }
    elseif kind == "reset-target" then
        red.state.reset_target = query
        M.open_choices("reset-mode", "Reset mode", { "Soft", "Mixed", "Hard", "Cancel" })
    elseif kind == "worktree-add-path" then
        red.state.worktree_path = query
        M.open_prompt("worktree-add-branch", "New branch (empty for detached)", "")
    elseif kind == "worktree-add-branch" then
        if query == "" then
            M.run_simple_git {
                "worktree",
                "add",
                "--detach",
                util.text(red.state.worktree_path),
            }
        else
            M.run_simple_git {
                "worktree",
                "add",
                "-b",
                query,
                util.text(red.state.worktree_path),
            }
        end
    elseif kind == "worktree-move-destination" then
        M.run_simple_git { "worktree", "move", util.text(red.state.worktree_old), query }
    elseif kind == "rebase-base" then
        red.state.rebase_base = query
        M.capture_git("rebase-log", { "log", "--reverse", "--format=%H%x09%s", query .. "..HEAD" })
    end
end

return M
