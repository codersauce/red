-- Typed command construction for operations where an invalid combination can
-- change repository history or the working tree.
local red = require("red")
local util = red.util
local M = {}

function M.status_args()
    return { "status", "--porcelain=v2", "--branch", "--show-stash", "-z", "--untracked-files=all" }
end

function M.sign_diff_args(staged, paths)
    local args = { "-c", "core.quotePath=false", "diff" }
    if staged then
        table.insert(args, "--cached")
    end
    table.insert(args, "--no-ext-diff")
    table.insert(args, "--no-prefix")
    table.insert(args, "--unified=0")
    table.insert(args, "--")
    for _, path in ipairs(paths) do
        table.insert(args, path)
    end
    return args
end

function M.detail_diff_args(section, path)
    if section == "untracked" then
        return {
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--color=never",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--",
            "/dev/null",
            path,
        }
    end
    local target = M.diff_target(section)
    local args = { "diff" }
    if target == "index" then
        table.insert(args, "--cached")
    elseif target == "worktree" then
    end
    table.insert(args, "--no-ext-diff")
    table.insert(args, "--color=never")
    table.insert(args, "--")
    table.insert(args, path)
    return args
end

function M.hunk_diff_args(action, path)
    local target = M.diff_target(action)
    local view = M.hunk_view(action)
    local args = { "diff" }
    if target == "index" then
        table.insert(args, "--cached")
    elseif target == "worktree" then
    end
    table.insert(args, "--no-ext-diff")
    if view == "navigation" then
        table.insert(args, "--unified=0")
    elseif view == "selection" then
        table.insert(args, "--unified=3")
    end
    table.insert(args, "--")
    table.insert(args, path)
    return args
end

function M.commit_args(mode)
    local mode = M.commit_mode(mode)
    local args = { "commit" }
    local no_edit = false
    if mode == "create" then
    elseif mode == "amend" then
        table.insert(args, "--amend")
    elseif mode == "amend_no_edit" then
        table.insert(args, "--amend")
        table.insert(args, "--no-edit")
        no_edit = true
    end
    if no_edit then
        return args
    end
    table.insert(args, "--cleanup=strip")
    table.insert(args, "-F")
    table.insert(args, "-")
    return args
end

function M.commit_history_args(count)
    if count < 0 then
        count = 0
    end
    if count > 50 then
        count = 50
    end
    return { "log", "--no-merges", "-n", "" .. count, "--format=%H%n%B%x1e" }
end

function M.apply_hunk_args(action)
    if action ~= "stage" and action ~= "unstage" and action ~= "reset" then
        return red.array()
    end
    local target = M.apply_target(action)
    local args = { "apply" }
    if target == "stage" then
        table.insert(args, "--cached")
    elseif target == "unstage" then
        table.insert(args, "--cached")
        table.insert(args, "--reverse")
    elseif target == "reset" then
        table.insert(args, "--reverse")
    end
    table.insert(args, "--unidiff-zero")
    table.insert(args, "-")
    return args
end

function M.apply_target(action)
    if action == "stage" then
        return "stage"
    end
    if action == "unstage" then
        return "unstage"
    end
    if action == "reset" then
        return "reset"
    end
    return "reset"
end

function M.diff_target(value)
    if value == "staged" or value == "unstage" then
        return "index"
    end
    return "worktree"
end

function M.hunk_view(action)
    if action == "next" or action == "previous" then
        return "navigation"
    end
    return "selection"
end

function M.commit_mode(mode)
    if mode == "--amend" then
        return "amend_no_edit"
    end
    if mode == "amend" then
        return "amend"
    end
    return "create"
end

return M
