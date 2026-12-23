local red = require("red")
local util = red.util
local M = require("controller")

function M.confirm_operation(operation, action)
    red.state.confirm_mode = "operation"
    red.state.confirm_operation = operation
    red.state.confirm_action = action
    M.open_confirmation("Abort " .. operation, "Discard the operation's in-progress state.", true)
end

function M.confirm_commit(mode, message)
    red.state.confirm_mode = "commit"
    red.state.commit_mode = mode
    red.state.pending_commit_message = message
    M.open_confirmation("Amend commit", "Rewrite HEAD with the new message.")
end

-- The title names the action, so it also labels the button that performs it.
-- Pass destructive when the action loses work, a ref or a worktree.
function M.open_action_confirmation(title, impact, selected, destructive)
    red.ui.open_confirm(
        title,
        impact,
        { selected = selected },
        { accept_label = title, cancel_label = "Cancel", destructive = destructive == true }
    )
end

function M.open_confirmation(title, impact, destructive)
    M.open_action_confirmation(title, impact, M.confirmation_selected, destructive)
end

function M.confirmation_selected(item)
    if item.id ~= "accept" then
        return
    end
    local mode = util.text(red.state.confirm_mode)
    if mode == "git" then
        M.run_simple_git(red.state.confirm_args)
    elseif mode == "operation" then
        M.run_operation_git(
            util.text(red.state.confirm_operation),
            util.text(red.state.confirm_action)
        )
    elseif mode == "commit" then
        M.run_commit(util.text(red.state.commit_mode), util.text(red.state.pending_commit_message))
    elseif mode == "commit-no-edit" then
        M.run_commit("--amend", "")
    end
end

function M.action_finished(event)
    if util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        local plugin_name = event.plugin_name
        M.force_refresh()
    end
end

function M.run_simple_git(args)
    M.run_git_task(args, { LC_ALL = "C" })
end

function M.record_command(args)
    local log = red.state.command_log
    table.insert(log, "git " .. table.concat(args, " "))
    red.state.command_log = log
end

function M.run_operation_git(operation, action)
    local args = { operation, "--" .. action }
    local env = { LC_ALL = "C" }
    if operation == "rebase" then
        env = { GIT_EDITOR = "true", LC_ALL = "C" }
    end
    M.run_git_task(args, env)
end

function M.run_git_task(args, env)
    if util.text(red.state.git_task_process) ~= "" or util.text(red.state.commit_process) ~= "" then
        red.ui.message("A Git operation is already in progress")
        return
    end
    M.cancel_git_progress_timers()
    M.record_command(args)
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        cwd = util.text(red.state.root, "."),
        env = env,
    }
    red.state.git_task_process = process_id
    red.state.git_task_error = ""
    red.state.git_task_operation = (function()
        if #args > 0 then
            return args[1]
        else
            return "git"
        end
    end)()
    red.state.git_task_start_message = M.git_task_start_message(args)
    red.state.git_task_success_message = M.git_task_success_message(args)
    red.state.git_task_busy_timer = red.time.set_timeout(180)
    red.on("process:" .. process_id, function(_, event)
        M.git_task_event(event)
    end)
end

function M.git_task_event(event)
    if util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.git_task_process then
            red.state.git_task_error = red.state.git_task_error .. line .. "\n"
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.finish_git_task(process_id, false, message)
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.git_task_process then
            return
        end
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        M.finish_git_task(process_id, exit_code == 0, "git exited with code " .. exit_code)
    elseif util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.git_task_process then
            red.state.git_task_error = red.state.git_task_error .. line .. "\n"
        end
    end
end

function M.finish_git_task(process_id, succeeded, fallback)
    if process_id ~= red.state.git_task_process then
        return
    end
    local error = red.text.trim(util.text(red.state.git_task_error))
    local operation = util.text(red.state.git_task_operation, "git")
    local success_message =
        util.text(red.state.git_task_success_message, "✓ Git operation completed")
    red.state.git_task_process = ""
    red.state.git_task_error = ""
    red.state.git_task_operation = ""
    red.state.git_task_start_message = ""
    red.state.git_task_success_message = ""
    if succeeded then
        M.complete_git_progress(success_message, true)
    else
        if error == "" then
            error = fallback
        end
        red.state.safe_sync_pending = false
        local compact_error = M.bounded_git_error(error)
        local failure_message = "Git operation failed: " .. compact_error
        if #util.split(error, "CONFLICT") > 1 then
            if operation == "merge" then
                failure_message = "Merge stopped: resolve conflicts"
            end
            if operation == "rebase" then
                failure_message = "Rebase stopped: resolve conflicts"
            end
            if operation == "cherry-pick" then
                failure_message = "Cherry-pick stopped: resolve conflicts"
            end
            if operation == "revert" then
                failure_message = "Revert stopped: resolve conflicts"
            end
        end
        M.complete_git_progress(failure_message, false)
        if compact_error ~= error then
            red.ui.message("Git operation details: " .. error)
        end
    end
    M.force_refresh()
end

function M.cancel_git_progress_timers()
    local busy_timer = util.text(red.state.git_task_busy_timer)
    if busy_timer ~= "" then
        red.time.cancel_timeout(busy_timer)
    end
    local done_timer = util.text(red.state.git_task_done_timer)
    if done_timer ~= "" then
        red.time.cancel_timeout(done_timer)
    end
    red.state.git_task_busy_timer = ""
    red.state.git_task_done_timer = ""
end

function M.create_git_progress_overlay()
    red.ui.create_overlay(
        "git-operation-progress",
        { align = "bottom", x_padding = 1, y_padding = 0, relative = "editor" }
    )
end

function M.show_git_progress(message)
    M.create_git_progress_overlay()
    red.ui.update_overlay("git-operation-progress", { { message, M.heading_style() } })
    red.ui.update_overlay_busy("git-operation-progress", true)
end

function M.begin_git_progress(message)
    M.cancel_git_progress_timers()
    M.show_git_progress(message)
end

function M.update_git_progress(message)
    M.create_git_progress_overlay()
    red.ui.update_overlay("git-operation-progress", { { message, M.heading_style() } })
    red.ui.update_overlay_busy("git-operation-progress", true)
end

function M.complete_git_progress(message, succeeded)
    M.cancel_git_progress_timers()
    M.create_git_progress_overlay()
    red.ui.update_overlay_busy("git-operation-progress", false)
    if succeeded then
        red.ui.update_overlay("git-operation-progress", { { message, M.success_style() } })
        red.state.git_task_done_timer = red.time.set_timeout(2500)
    else
        red.ui.update_overlay("git-operation-progress", { { message, M.warning_style() } })
        red.state.git_task_done_timer = red.time.set_timeout(5000)
    end
    red.ui.message(message)
end

function M.dismiss_git_progress()
    M.cancel_git_progress_timers()
    red.ui.remove_overlay("git-operation-progress")
end

function M.git_task_target(args)
    if #args <= 1 then
        return ""
    end
    return args[#args]
end

function M.git_task_start_message(args)
    if #args == 0 then
        return "Running Git operation…"
    end
    local operation = args[1]
    local target = M.git_task_target(args)
    if operation == "fetch" then
        return "Fetching remote changes…"
    end
    if operation == "pull" then
        return "Pulling remote changes…"
    end
    if operation == "push" then
        return "Pushing tags…"
    end
    if operation == "switch" then
        return "Switching to " .. target .. "…"
    end
    if operation == "merge" then
        return "Merging " .. target .. "…"
    end
    if operation == "rebase" then
        return "Rebasing " .. target .. "…"
    end
    if operation == "cherry-pick" then
        return "Cherry-picking " .. target .. "…"
    end
    if operation == "revert" then
        return "Reverting " .. target .. "…"
    end
    if operation == "reset" then
        return "Resetting to " .. target .. "…"
    end
    if operation == "stash" then
        return "Updating stash…"
    end
    if operation == "worktree" then
        return "Updating worktrees…"
    end
    if operation == "branch" then
        return "Updating branches…"
    end
    if operation == "tag" then
        return "Updating tags…"
    end
    if operation == "remote" then
        return "Updating remotes…"
    end
    return "Running git " .. operation .. "…"
end

function M.git_task_success_message(args)
    if #args == 0 then
        return "✓ Git operation completed"
    end
    local operation = args[1]
    local target = M.git_task_target(args)
    if operation == "fetch" then
        return "✓ Fetch completed"
    end
    if operation == "pull" then
        return "✓ Pull completed"
    end
    if operation == "push" then
        return "✓ Tags pushed"
    end
    if operation == "switch" then
        return "✓ Switched to " .. target
    end
    if operation == "merge" then
        return "✓ Merged " .. target
    end
    if operation == "rebase" then
        return "✓ Rebase completed"
    end
    if operation == "cherry-pick" then
        return "✓ Cherry-picked " .. target
    end
    if operation == "revert" then
        return "✓ Reverted " .. target
    end
    if operation == "reset" then
        return "✓ Reset completed"
    end
    if operation == "stash" then
        return "✓ Stash updated"
    end
    if operation == "worktree" then
        return "✓ Worktrees updated"
    end
    if operation == "branch" then
        return "✓ Branches updated"
    end
    if operation == "tag" then
        return "✓ Tags updated"
    end
    if operation == "remote" then
        return "✓ Remotes updated"
    end
    return "✓ Git " .. operation .. " completed"
end

return M
