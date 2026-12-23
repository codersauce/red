local red = require("red")
local util = red.util
local M = require("controller")

function M.capture_git(kind, args)
    if red.state.capture_process ~= "" then
        red.process.kill(red.state.capture_process)
    end
    red.state.capture_kind = kind
    red.state.capture_output = ""
    M.record_command(args)
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.state.capture_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.capture_event(event)
    end)
end

function M.capture_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id ~= red.state.capture_process then
            return
        end
        red.state.capture_output = red.state.capture_output .. line
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        if process_id ~= red.state.capture_process then
            return
        end
        red.state.capture_process = ""
        M.capture_finished()
    elseif util.kind(event) == "stderr" then
    elseif util.kind(event) == "error" then
    end
end

function M.capture_finished()
    local kind = util.text(red.state.capture_kind)
    local output = util.text(red.state.capture_output)
    if kind == "root" then
        local root = red.text.trim(output)
        if root ~= "" then
            red.state.root = root
        end
        M.capture_git("git-dir", { "rev-parse", "--git-dir" })
    elseif kind == "git-dir" then
        local git_dir = red.text.trim(output)
        if git_dir ~= "" then
            M.watch_git_directory(git_dir)
        end
    elseif kind == "detail" then
        red.state.detail = M.detail_lines(output)
        M.render_dashboard()
    elseif
        kind == "branches-checkout"
        or kind == "branches-delete"
        or kind == "branches-merge"
        or kind == "branches-rebase"
    then
        M.open_line_items(kind, "Branches", output)
    elseif kind == "tags-delete" then
        M.open_line_items(kind, "Tags", output)
    elseif kind == "tags-push" then
        M.open_tag_push_items(output)
    elseif kind == "stashes" then
        M.open_line_items(kind, "Stashes", output)
    elseif kind == "remotes" then
        M.open_line_items(kind, "Remotes", output)
    elseif kind == "worktrees" then
        M.open_worktree_items(output)
    elseif kind == "log" then
        M.open_log_items(output)
    elseif kind == "rebase-log" then
        M.start_rebase_plan(output)
    end
end

function M.open_line_items(kind, title, output)
    local items = red.array()
    local lines = util.split(output, "\n")
    local index = 0
    while index < #lines and #items < 500 do
        local line = lines[index + 1]
        if red.text.trim(line) ~= "" then
            table.insert(items, {
                id = line,
                label = line,
                kind = M.git_entity_kind(kind),
                data = { menu_kind = kind, value = line },
            })
        end
        index = index + 1
    end
    table.insert(items, { id = "Cancel", label = "Cancel", kind = "Cancel" })
    M.open_items(title, items)
end

function M.open_tag_push_items(output)
    local items = red.array()
    local lines = util.split(output, "\n")
    local index = 0
    while index < #lines and #items < 500 do
        local line = lines[index + 1]
        if red.text.trim(line) ~= "" then
            table.insert(items, {
                id = line,
                label = line,
                kind = "GitTag",
                data = { menu_kind = "tags-push", value = line },
            })
        end
        index = index + 1
    end
    table.insert(
        items,
        { id = "All tags", label = "All tags", kind = "GitTag", data = { menu_kind = "tags-push" } }
    )
    table.insert(items, { id = "Cancel", label = "Cancel", kind = "Cancel" })
    M.open_items("Push tag", items)
end

function M.branch_menu()
    M.open_choices(
        "branch-menu",
        "Branch",
        { "Checkout", "Create", "Rename current", "Delete", "Merge", "Rebase onto", "Cancel" }
    )
end

function M.tag_menu()
    M.open_choices(
        "tag-menu",
        "Tag",
        { "Create lightweight", "Create annotated", "Delete", "Push", "Cancel" }
    )
end

function M.stash_menu()
    M.open_choices(
        "stash-menu",
        "Stash",
        { "Push", "Push including untracked", "Apply", "Pop", "Drop", "Cancel" }
    )
end

function M.worktree_menu()
    M.open_choices(
        "worktree-menu",
        "Worktree",
        { "List", "Add", "Move", "Lock", "Unlock", "Remove", "Prune", "Cancel" }
    )
end

function M.remote_menu()
    M.open_choices("remote-menu", "Remote", { "List", "Add", "Rename", "Remove", "Cancel" })
end

function M.reset_menu()
    M.open_prompt("reset-target", "Reset target", "HEAD~1")
end

function M.interactive_rebase()
    M.open_prompt(
        "rebase-base",
        "Interactive rebase base",
        util.text(red.state.state.upstream, "HEAD~5")
    )
end

function M.operation_menu()
    local operation = util.text(red.state.operation)
    if operation == "" then
        return
    end
    if operation == "rebase" then
        M.open_choices("operation-menu", operation, { "Continue", "Skip", "Abort", "Cancel" })
    else
        M.open_choices("operation-menu", operation, { "Continue", "Abort", "Cancel" })
    end
end

function M.log_view()
    M.capture_git("log", {
        "log",
        "--graph",
        "--decorate",
        "--date=short",
        "--pretty=format:%H%x09%h%x09%ad%x09%an%x09%s",
        "-n",
        "200",
    })
end

function M.open_worktree_items(output)
    local items = red.array()
    local lines = util.split(output, "\n")
    local index = 0
    while index < #lines and #items < 500 do
        local line = lines[index + 1]
        if util.starts_with(line, "worktree ") then
            local path = util.slice(line, 9)
            local normalized = util.replace(path, "\\", "/")
            local parts = util.split(normalized, "/")
            local name = util.text(parts[#parts], normalized)
            local parents = red.array()
            local part_index = 0
            while part_index < #parts - 1 do
                table.insert(parents, parts[part_index + 1])
                part_index = part_index + 1
            end
            table.insert(items, {
                id = path,
                label = name,
                kind = "GitWorktree",
                annotation = table.concat(parents, "/"),
                data = { menu_kind = "worktrees", value = path, search_path = normalized },
            })
        end
        index = index + 1
    end
    table.insert(items, { id = "Cancel", label = "Cancel", kind = "Cancel" })
    M.open_name_first_items("Worktrees", items)
end

function M.open_log_items(output)
    local items = red.array()
    for _, line in ipairs(util.split(output, "\n")) do
        if red.text.trim(line) ~= "" then
            local clean = red.text.trim(line)
            local fields = util.split(clean, "\t")
            if #fields >= 5 then
                local graph_fields = util.split(red.text.trim(fields[1]), " ")
                local oid = graph_fields[#graph_fields]
                table.insert(items, {
                    id = oid,
                    label = fields[2] .. " " .. fields[5],
                    kind = "GitCommit",
                    detail = fields[3] .. " " .. fields[4],
                    data = { menu_kind = "log-select", oid = oid },
                })
            end
        end
    end
    M.open_name_first_items("Git log", items)
end

function M.start_rebase_plan(output)
    local commits = red.array()
    local lines = util.split(output, "\n")
    local index = 0
    while index < #lines and #commits < 500 do
        local line = lines[index + 1]
        if red.text.trim(line) ~= "" then
            local fields = util.split(line, "\t")
            table.insert(commits, { oid = fields[1], subject = fields[2] })
        end
        index = index + 1
    end
    if #commits == 0 then
        return
    end
    red.state.rebase_commits = commits
    red.state.rebase_index = 0
    red.state.rebase_todo = red.array()
    M.show_rebase_choice()
end

function M.show_rebase_choice()
    local commits = red.state.rebase_commits
    local index = util.integer(red.state.rebase_index)
    if index >= #commits then
        M.run_rebase_todo()
        return
    end
    local commit = commits[index + 1]
    local choices = { "pick", "edit", "drop", "Cancel rebase" }
    if index > 0 then
        choices = { "pick", "edit", "squash", "fixup", "drop", "Cancel rebase" }
    end
    M.open_choices("rebase-choice", util.slice(commit.oid, 0, 8) .. " " .. commit.subject, choices)
end

function M.run_rebase_todo()
    local todo = table.concat(red.state.rebase_todo, "\n") .. "\n"
    local args = { "rebase", "-i", util.text(red.state.rebase_base, "HEAD~5") }
    M.run_git_task(args, {
        GIT_SEQUENCE_EDITOR = util.text(red.state.executable, "red") .. " --process-editor-replace",
        GIT_EDITOR = "true",
        RED_PROCESS_EDITOR_CONTENT = todo,
        LC_ALL = "C",
    })
end

function M.menu_selected(item)
    local value = util.text(item.id)
    if value == "Cancel" or value == "Close" then
        return
    end
    local kind = util.text(util.get(item, "data", "menu_kind"), "")
    if kind == "branch-menu" or util.starts_with(kind, "branches-") then
        M.branch_item_selected(kind, value)
    elseif kind == "tag-menu" or util.starts_with(kind, "tags-") then
        M.tag_item_selected(kind, value)
    elseif kind == "stash-menu" or kind == "stashes" then
        M.stash_item_selected(kind, value)
    elseif kind == "remote-menu" or kind == "remotes" then
        M.remote_item_selected(kind, value)
    elseif kind == "worktree-menu" or kind == "worktree-head" or kind == "worktrees" then
        M.worktree_item_selected(kind, value)
    elseif kind == "reset-mode" then
        M.reset_mode_selected(value)
    elseif kind == "operation-menu" then
        M.operation_item_selected(value)
    elseif kind == "push-remote" then
        M.begin_push_remote_preview(value)
    elseif kind == "log-select" or kind == "log-action" then
        M.log_item_selected(kind, item, value)
    elseif kind == "rebase-choice" then
        M.rebase_item_selected(value)
    end
end

function M.branch_item_selected(kind, value)
    if kind == "branch-menu" then
        if value == "Checkout" then
            M.capture_git(
                "branches-checkout",
                { "for-each-ref", "--format=%(refname:short)", "refs/heads" }
            )
        elseif value == "Create" then
            M.open_prompt("branch-create", "New branch name", "")
        elseif value == "Rename current" then
            M.open_prompt("branch-rename", "Rename branch", util.text(red.state.state.head))
        elseif value == "Delete" then
            M.capture_git(
                "branches-delete",
                { "for-each-ref", "--format=%(refname:short)", "refs/heads" }
            )
        elseif value == "Merge" then
            M.capture_git(
                "branches-merge",
                { "for-each-ref", "--format=%(refname:short)", "refs/heads" }
            )
        elseif value == "Rebase onto" then
            M.capture_git(
                "branches-rebase",
                { "for-each-ref", "--format=%(refname:short)", "refs/heads" }
            )
        end
    elseif kind == "branches-checkout" then
        M.run_simple_git { "switch", value }
    elseif kind == "branches-delete" then
        M.confirm_git("Delete branch", value, { "branch", "-d", value }, true)
    elseif kind == "branches-merge" then
        M.run_simple_git { "merge", "--no-edit", value }
    elseif kind == "branches-rebase" then
        M.run_simple_git { "rebase", value }
    end
end

function M.tag_item_selected(kind, value)
    if kind == "tag-menu" then
        if value == "Create lightweight" then
            M.open_prompt("tag-create", "Tag name", "")
        elseif value == "Create annotated" then
            M.open_prompt("tag-annotated-name", "Tag name", "")
        elseif value == "Delete" then
            M.capture_git(
                "tags-delete",
                { "for-each-ref", "--format=%(refname:short)", "refs/tags" }
            )
        elseif value == "Push" then
            M.capture_git("tags-push", { "for-each-ref", "--format=%(refname:short)", "refs/tags" })
        end
    elseif kind == "tags-delete" then
        M.confirm_git("Delete tag", value, { "tag", "-d", value }, true)
    elseif kind == "tags-push" then
        if value == "All tags" then
            M.run_simple_git { "push", "--tags" }
        else
            M.run_simple_git { "push", "origin", "refs/tags/" .. value }
        end
    end
end

function M.stash_item_selected(kind, value)
    if kind == "stash-menu" then
        if value == "Push" then
            M.open_prompt("stash-push", "Stash message", "")
        elseif value == "Push including untracked" then
            M.run_simple_git { "stash", "push", "--include-untracked" }
        else
            red.state.stash_action = red.text.lower(value)
            M.capture_git("stashes", { "stash", "list", "--format=%gd%x09%s" })
        end
    else
        local ref = util.split(value, "\t")[1]
        local action = util.text(red.state.stash_action, "apply")
        if action == "drop" then
            M.confirm_git("Drop stash", value, { "stash", action, ref }, true)
        else
            M.run_simple_git { "stash", action, ref }
        end
    end
end

function M.remote_item_selected(kind, value)
    if kind == "remote-menu" then
        if value == "List" then
            red.state.remote_action = "list"
            M.capture_git("remotes", { "remote" })
        elseif value == "Add" then
            M.open_prompt("remote-add-name", "Remote name", "origin")
        else
            red.state.remote_action = red.text.lower(value)
            M.capture_git("remotes", { "remote" })
        end
    else
        if util.text(red.state.remote_action) == "remove" then
            M.confirm_git("Remove remote", value, { "remote", "remove", value })
        elseif util.text(red.state.remote_action) == "rename" then
            red.state.remote_old = value
            M.open_prompt("remote-rename-new", "New remote name", value)
        end
    end
end

function M.worktree_item_selected(kind, value)
    if kind == "worktree-menu" then
        if value == "List" then
            red.state.worktree_action = "list"
            M.capture_git("worktrees", { "worktree", "list", "--porcelain" })
        elseif value == "Add" then
            M.open_prompt("worktree-add-path", "Worktree path", "")
        elseif value == "Prune" then
            M.confirm_git(
                "Prune worktrees",
                "Remove stale worktree administrative records.",
                { "worktree", "prune" }
            )
        else
            red.state.worktree_action = red.text.lower(value)
            M.capture_git("worktrees", { "worktree", "list", "--porcelain" })
        end
    elseif kind == "worktree-head" then
        -- An empty input means cancel, so a detached worktree is its own choice.
        if value == "New branch" then
            M.open_prompt("worktree-add-branch", "New branch name", "")
        else
            M.run_simple_git { "worktree", "add", "--detach", util.text(red.state.worktree_path) }
        end
    else
        local action = util.text(red.state.worktree_action)
        if action == "move" then
            red.state.worktree_old = value
            M.open_prompt("worktree-move-destination", "Move worktree to", value)
        elseif action ~= "" then
            if action == "remove" then
                M.confirm_git("Remove worktree", value, { "worktree", action, value }, true)
            else
                M.run_simple_git { "worktree", action, value }
            end
        end
    end
end

function M.reset_mode_selected(value)
    local args =
        { "reset", "--" .. red.text.lower(value), util.text(red.state.reset_target, "HEAD~1") }
    if value == "Hard" then
        M.confirm_git("Hard reset", "Working tree and index changes will be discarded.", args, true)
    else
        M.run_simple_git(args)
    end
end

function M.operation_item_selected(value)
    local operation = util.text(red.state.operation)
    local action = red.text.lower(value)
    if action == "abort" then
        M.confirm_operation(operation, action)
    else
        M.run_operation_git(operation, action)
    end
end

function M.log_item_selected(kind, item, value)
    if kind == "log-select" then
        red.state.log_oid = util.get(item, "data", "oid")
        red.state.commit_view_label = item.label
        M.open_choices(
            "log-action",
            item.label,
            { "Open", "Cherry-pick", "Revert", "Create branch", "Create tag", "Cancel" }
        )
    else
        local oid = util.text(red.state.log_oid)
        if value == "Open" then
            M.open_commit_view(oid, util.text(red.state.commit_view_label, oid))
        elseif value == "Cherry-pick" then
            M.run_simple_git { "cherry-pick", oid }
        elseif value == "Revert" then
            M.confirm_git("Revert commit", oid, { "revert", "--no-edit", oid })
        elseif value == "Create branch" then
            M.open_prompt("log-branch-create", "Branch name", "")
        elseif value == "Create tag" then
            M.open_prompt("log-tag-create", "Tag name", "")
        end
    end
end

return M
