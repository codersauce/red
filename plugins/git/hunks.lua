local red = require("red")
local util = red.util
local git_commands = require("commands")
local git_patch = require("patch")
local M = require("controller")

function M.begin_hunk_action(action)
    red.state.hunk_action = action
    red.editor.windows(M.hunk_windows_loaded)
end

function M.hunk_windows_loaded(result)
    local path = ""
    local buffer_index = -1
    for _, window in ipairs(result.windows) do
        if util.boolean(window.active) then
            path = util.text(window.buffer_path)
            buffer_index = util.integer(window.buffer_index, -1)
        end
    end
    local action = util.text(red.state.hunk_action)
    if path == "" then
        if action == "next" or action == "previous" then
            M.print_hunk_boundary(action == "next")
        end
        return
    end
    red.state.hunk_path = path
    red.state.hunk_disk_path = path
    red.state.hunk_path = M.repository_path(path)
    red.state.hunk_buffer = buffer_index
    red.state.hunk_selection = nil
    if action == "stage" then
        red.buffers.text(M.hunk_buffer_text)
        return
    end
    M.spawn_hunk_diff(action)
end

function M.hunk_buffer_text(event)
    red.state.hunk_unsaved = true
    red.state.hunk_patch = ""
    local path = util.text(red.state.hunk_path)
    local disk_path = util.text(red.state.hunk_disk_path)
    local process_id = red.process.spawn {
        command = M.program,
        args = { "diff", "--no-index", "--no-ext-diff", "--unified=3", "--", disk_path, "-" },
        stdin = util.text(event.text),
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.on("process:" .. process_id, function(_, event)
        M.hunk_diff_event(event)
    end)
end

function M.spawn_hunk_diff(action)
    red.state.hunk_unsaved = false
    red.state.hunk_patch = ""
    local process_id = red.process.spawn {
        command = M.program,
        args = git_commands.hunk_diff_args(action, util.text(red.state.hunk_path)),
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.on("process:" .. process_id, function(_, event)
        M.hunk_diff_event(event)
    end)
end

function M.repository_path(path)
    local root = util.text(red.state.root, ".")
    if util.starts_with(path, root .. "/") then
        return util.slice(path, util.length(root) + 1)
    end
    return path
end

function M.hunk_diff_event(event)
    if util.kind(event) == "stdout" then
        local line = event.line
        local patch = line
        if red.state.hunk_unsaved then
            patch = M.normalize_unsaved_patch(patch, red.state.hunk_path)
        end
        red.state.hunk_patch = patch
    elseif util.kind(event) == "exit" then
        if red.state.hunk_unsaved and red.state.hunk_patch == "" then
            M.spawn_hunk_diff(red.state.hunk_action)
            return
        end
        red.editor.selection(M.hunk_selection_loaded)
    elseif util.kind(event) == "stderr" then
    elseif util.kind(event) == "error" then
    end
end

function M.normalize_unsaved_patch(patch, path)
    return util.text(git_patch.normalize_unsaved(patch, path), "")
end

function M.hunk_selection_loaded(selection)
    red.state.hunk_selection = selection
    red.editor.cursor(M.hunk_cursor_loaded)
end

function M.hunk_cursor_loaded(cursor)
    local action = util.text(red.state.hunk_action)
    local patch = util.text(red.state.hunk_patch)
    if action == "next" or action == "previous" then
        M.navigate_patch(patch, util.integer(cursor.y), action == "next")
        return
    end
    local selected = ""
    if util.present(red.state.hunk_selection) then
        local selection = red.state.hunk_selection
        if util.integer(selection.buffer_index, -1) == util.integer(red.state.hunk_buffer, -2) then
            local start_line = util.integer(selection.start.y)
            local end_line = util.integer(selection["end"].y, start_line)
            if end_line < start_line then
                local swap = start_line
                start_line = end_line
                end_line = swap
            end
            selected = M.patch_for_line_range(patch, start_line, end_line)
        end
    end
    if selected == "" then
        selected = M.patch_for_hunk(patch, util.integer(cursor.y))
    end
    if selected == "" then
        red.ui.warn("No Git hunk under cursor")
        return
    end
    red.state.hunk_patch = selected
    if action == "reset" then
        red.ui.open_picker("Reset hunk", {
            { id = "cancel", label = "Cancel", kind = "Cancel" },
            { id = "proceed", label = "Proceed", kind = "Destructive" },
        }, { status = "This cannot be undone by Red." }, { selected = M.reset_confirmed })
    else
        M.apply_hunk(action, selected)
    end
end

function M.reset_confirmed(item)
    if item.id == "proceed" then
        M.apply_hunk("reset", util.text(red.state.hunk_patch))
    end
end

function M.navigate_patch(patch, cursor_line, forward)
    local starts = M.hunk_starts(patch)
    if #starts == 0 then
        M.print_hunk_boundary(forward)
        return
    end
    local target = -1
    if forward then
        for _, line in ipairs(starts) do
            if line > cursor_line and target == -1 then
                target = line
            end
        end
    else
        for _, line in ipairs(starts) do
            if line < cursor_line then
                target = line
            end
        end
    end
    if target == -1 then
        M.print_hunk_boundary(forward)
        return
    end
    red.editor.set_cursor_position(0, target, true)
end

function M.print_hunk_boundary(_forward)
    red.ui.warn("No more Git hunks to move to")
end

function M.hunk_starts(patch)
    return git_patch.hunk_starts(patch)
end

function M.patch_for_hunk(patch, cursor_line)
    return util.text(git_patch.editor_hunk(patch, cursor_line), "")
end

function M.patch_for_line_range(patch, start_line, end_line)
    return util.text(git_patch.editor_range(patch, start_line, end_line), "")
end

function M.apply_hunk(action, patch)
    local previous = util.text(red.state.apply_check_process)
    if previous ~= "" then
        red.process.kill(previous)
    end
    red.state.apply_check_action = action
    red.state.apply_check_patch = patch
    local args = M.apply_hunk_args(action)
    table.insert(args, "--check")
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        stdin = patch .. "\n",
        cwd = util.text(red.state.root, "."),
    }
    red.state.apply_check_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.apply_hunk_check_finished(event)
    end)
end

function M.apply_hunk_args(action)
    return git_commands.apply_hunk_args(action)
end

function M.apply_hunk_check_finished(event)
    if util.kind(event) ~= "exit" then
        return
    end
    local process_id = event.process_id
    local code = event.code
    local plugin_name = event.plugin_name
    if process_id ~= red.state.apply_check_process then
        return
    end
    red.state.apply_check_process = ""
    local exit_code = 1
    if util.present(code) then
        local value = code
        exit_code = value
    end
    if exit_code ~= 0 then
        red.ui.message("Git rejected the selected patch; refresh and try again")
        return
    end
    local action = util.text(red.state.apply_check_action)
    local patch = util.text(red.state.apply_check_patch)
    local process_id = red.process.spawn {
        command = M.program,
        args = M.apply_hunk_args(action),
        stdin = patch .. "\n",
        cwd = util.text(red.state.root, "."),
    }
    red.on("process:" .. process_id, function(_, event)
        M.action_finished(event)
    end)
end

function M.deactivate()
    M.stop_range()
    M.cancel_status()
    M.cancel_detail_timer()
    for _, job in ipairs(red.state.operation_jobs) do
        red.process.kill(job.id)
    end
    red.state.operation_jobs = red.array()
    local push_done_timer = util.text(red.state.push_done_timer)
    if push_done_timer ~= "" then
        red.time.cancel_timeout(push_done_timer)
    end
    local git_task_busy_timer = util.text(red.state.git_task_busy_timer)
    if git_task_busy_timer ~= "" then
        red.time.cancel_timeout(git_task_busy_timer)
    end
    local git_task_done_timer = util.text(red.state.git_task_done_timer)
    if git_task_done_timer ~= "" then
        red.time.cancel_timeout(git_task_done_timer)
    end
    for _, process_id in ipairs {
        red.state.capture_process,
        util.text(red.state.git_task_process),
        util.text(red.state.commit_process),
        util.text(red.state.commit_context_process),
        util.text(red.state.commit_history_process),
        util.text(red.state.commit_view_process),
    } do
        if process_id ~= "" then
            red.process.kill(process_id)
        end
    end
    local push_preview_process = util.text(red.state.push_preview_process)
    if push_preview_process ~= "" then
        red.process.kill(push_preview_process)
    end
    local push_process = util.text(red.state.push_process)
    if push_process ~= "" then
        red.process.kill(push_process)
    end
    red.state.push_done_timer = ""
    red.state.git_task_busy_timer = ""
    red.state.git_task_done_timer = ""
    if util.text(red.state.watch_path) ~= "" then
        red.workspace.unwatch(1502)
    end
    red.ui.clear_gutter_signs("git-signs")
    red.ui.close_workspace("git-dashboard")
    red.ui.remove_overlay("git-push-progress")
    red.ui.remove_overlay("git-operation-progress")
end

red.lifecycle("deactivate", M.deactivate)

return M
