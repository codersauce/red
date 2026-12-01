local red = require("red")
local util = red.util
local M = require("controller")

function M.safe_sync()
    red.state.safe_sync_pending = true
    M.run_simple_git { "fetch", "--prune" }
end

function M.safe_sync_after_refresh()
    local state = red.state.state
    if #state.staged + #state.unstaged + #state.untracked + #state.conflicted > 0 then
        M.complete_git_progress("Safe sync stopped: working tree is dirty", false)
        M.render_error("Safe sync stopped: working tree is dirty")
        return
    end
    if util.text(state.upstream) == "" then
        M.dismiss_git_progress()
        M.push_menu()
        return
    end
    if util.integer(state.ahead) > 0 and util.integer(state.behind) > 0 then
        M.complete_git_progress("Safe sync stopped: branch histories diverged", false)
        M.render_error("Safe sync stopped: branch histories diverged")
    elseif util.integer(state.behind) > 0 then
        M.run_simple_git { "pull", "--ff-only" }
    elseif util.integer(state.ahead) > 0 then
        M.dismiss_git_progress()
        M.push_menu()
    else
        M.complete_git_progress("✓ Already up to date", true)
        M.render_dashboard()
    end
end

function M.push_menu()
    if util.text(red.state.push_preview_process) ~= "" then
        red.ui.message("Preparing push details…")
        return
    end
    if util.text(red.state.push_process) ~= "" then
        red.ui.message("A Git push is already in progress")
        return
    end
    local state = red.state.state
    if util.text(state.upstream) ~= "" then
        if util.integer(state.ahead) <= 0 then
            red.ui.message("Already up to date with " .. state.upstream)
            return
        end
        M.begin_push_log_preview("", state.upstream, { "push" }, util.integer(state.ahead))
    else
        M.open_choices("push-remote", "Set upstream", { "origin", "Cancel" })
    end
end

function M.begin_push_remote_preview(remote)
    local state = red.state.state
    local head = util.text(state.head)
    if head == "" then
        red.ui.message("Cannot push a detached HEAD")
        return
    end
    red.state.push_remote = remote
    red.state.push_target = remote .. "/" .. head
    red.state.push_args = { "push", "--set-upstream", remote, head }
    M.spawn_push_preview(
        "count",
        { "rev-list", "--count", "HEAD", "--not", "--remotes=" .. remote }
    )
end

function M.begin_push_log_preview(remote, target, args, count)
    red.state.push_remote = remote
    red.state.push_target = target
    red.state.push_args = args
    red.state.push_count = count
    local revision = target .. "..HEAD"
    if remote ~= "" then
        revision = "HEAD"
    end
    local log_args = { "log", "--format=%h%x09%s", "--max-count=9", revision }
    if remote ~= "" then
        table.insert(log_args, "--not")
        table.insert(log_args, "--remotes=" .. remote)
    end
    M.spawn_push_preview("log", log_args)
end

function M.spawn_push_preview(stage, args)
    red.state.push_preview_stage = stage
    red.state.push_preview_output = ""
    red.state.push_preview_error = ""
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        cwd = util.text(red.state.root, "."),
        env = { GIT_PAGER = "cat", LC_ALL = "C" },
        raw_output = true,
    }
    red.state.push_preview_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.push_preview_event(event)
    end)
end

function M.push_preview_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.push_preview_process then
            red.state.push_preview_output = red.state.push_preview_output .. line
        end
    elseif util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.push_preview_process then
            red.state.push_preview_error = red.state.push_preview_error .. line
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.fail_push_preview(process_id, message)
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.push_preview_process then
            return
        end
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code ~= 0 then
            M.fail_push_preview(process_id, "git exited with code " .. exit_code)
            return
        end
        local stage = util.text(red.state.push_preview_stage)
        local output = util.text(red.state.push_preview_output)
        red.state.push_preview_process = ""
        if stage == "count" then
            local count = util.integer(red.text.trim(output), 0)
            if count <= 0 then
                red.ui.message("Nothing to push to " .. red.state.push_target)
                return
            end
            M.begin_push_log_preview(
                util.text(red.state.push_remote),
                util.text(red.state.push_target),
                red.state.push_args,
                count
            )
        else
            M.show_push_confirmation(output)
        end
    end
end

function M.fail_push_preview(process_id, fallback)
    if process_id ~= red.state.push_preview_process then
        return
    end
    red.state.push_preview_process = ""
    local error = red.text.trim(util.text(red.state.push_preview_error))
    if error == "" then
        error = fallback
    end
    red.ui.message("Could not prepare push: " .. M.bounded_git_error(error))
end

function M.show_push_confirmation(output)
    local state = red.state.state
    local target = util.text(red.state.push_target)
    local count = util.integer(red.state.push_count)
    local rows = red.array()
    table.insert(rows, {
        { text = util.text(state.head, "HEAD"), style = M.branch_style() },
        { text = "  →  ", style = M.muted_style() },
        { text = target, style = M.heading_style() },
    })
    table.insert(rows, {
        {
            text = count .. (function()
                if count == 1 then
                    return " outgoing commit"
                else
                    return " outgoing commits"
                end
            end)(),
            style = M.success_style(),
        },
    })
    if util.integer(state.behind) > 0 and util.text(state.upstream) ~= "" then
        table.insert(rows, {
            {
                text = "Remote is also ahead by " .. state.behind .. "; the push may be rejected.",
                style = M.warning_style(),
            },
        })
    end
    table.insert(rows, { { text = "", style = M.normal_style() } })
    local shown = 0
    for _, line in ipairs(util.split(output, "\n")) do
        if red.text.trim(line) ~= "" and shown < 8 then
            local fields = util.split(red.text.trim(line), "\t")
            local subject = ""
            if #fields > 1 then
                subject = fields[2]
            end
            table.insert(rows, {
                { text = fields[1] .. "  ", style = M.muted_style() },
                { text = subject, style = M.normal_style() },
            })
            shown = shown + 1
        end
    end
    if count > shown then
        table.insert(
            rows,
            { { text = "… and " .. count - shown .. " more", style = M.muted_style() } }
        )
    end
    red.ui.open_confirm(
        "Push changes",
        "Review the outgoing commits before pushing.",
        { selected = M.push_confirmed },
        { accept_label = "Push", cancel_label = "Cancel", rows = rows }
    )
end

function M.push_confirmed(item)
    if item.id ~= "accept" then
        return
    end
    M.dismiss_git_progress()
    local done_timer = util.text(red.state.push_done_timer)
    if done_timer ~= "" then
        red.time.cancel_timeout(done_timer)
        red.state.push_done_timer = ""
    end
    local args = red.state.push_args
    local target = util.text(red.state.push_target, "remote")
    local count = util.integer(red.state.push_count)
    local commit_label = (function()
        if count == 1 then
            return "commit"
        else
            return "commits"
        end
    end)()
    M.record_command(args)
    red.ui.create_overlay(
        "git-push-progress",
        { align = "bottom", x_padding = 1, y_padding = 0, relative = "editor" }
    )
    red.ui.update_overlay("git-push-progress", {
        {
            "Pushing " .. count .. " " .. commit_label .. " to " .. target .. "…",
            M.heading_style(),
        },
    })
    red.ui.update_overlay_busy("git-push-progress", true)
    red.state.push_error = ""
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        cwd = util.text(red.state.root, "."),
        env = { LC_ALL = "C" },
    }
    red.state.push_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.push_event(event)
    end)
end

function M.push_event(event)
    if util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.push_process then
            red.state.push_error = red.state.push_error .. line
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.finish_push(process_id, false, message)
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.push_process then
            return
        end
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        M.finish_push(process_id, exit_code == 0, "git push exited with code " .. exit_code)
    elseif util.kind(event) == "stdout" then
    end
end

function M.finish_push(process_id, succeeded, fallback)
    if process_id ~= red.state.push_process then
        return
    end
    red.state.push_process = ""
    red.ui.update_overlay_busy("git-push-progress", false)
    local target = util.text(red.state.push_target, "remote")
    if succeeded then
        local count = util.integer(red.state.push_count)
        local commit_label = (function()
            if count == 1 then
                return "commit"
            else
                return "commits"
            end
        end)()
        local message = "✓ Pushed " .. count .. " " .. commit_label .. " to " .. target
        red.ui.update_overlay("git-push-progress", { { message, M.success_style() } })
        red.ui.message(message)
        red.state.push_done_timer = red.time.set_timeout(2500)
        M.force_refresh()
    else
        local error = red.text.trim(util.text(red.state.push_error))
        if error == "" then
            error = fallback
        end
        local message = "Push failed: " .. M.bounded_git_error(error)
        red.ui.update_overlay("git-push-progress", { { message, M.warning_style() } })
        red.ui.message(message)
        red.state.push_done_timer = red.time.set_timeout(5000)
    end
end

function M.bounded_git_error(error)
    local compact = red.text.trim(util.split(error, "\n")[1])
    if util.length(compact) <= 240 then
        return compact
    end
    return util.slice(compact, 0, 237) .. "…"
end

return M
