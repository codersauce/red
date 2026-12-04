local red = require("red")
local util = red.util
local git_commands = require("commands")
local git_patch = require("patch")
local range_diff = require("range_diff")
local M = require("controller")

function M.clear_detail(message, clear_path)
    M.cancel_detail_timer()
    local process_id = red.state.detail_process
    if process_id ~= "" then
        red.process.kill(process_id)
    end
    red.state.detail_process = ""
    red.state.detail_output = ""
    red.state.detail_pending_output = ""
    red.state.detail_status = ""
    red.state.detail_error = ""
    red.state.detail_document = nil
    red.state.detail_rendered_path = ""
    red.state.detail_rendered_section = ""
    red.state.detail = { { { text = message, style = M.muted_style() } } }
    if clear_path then
        red.state.detail_path = ""
        red.state.detail_section = ""
    end
end

function M.show_detail(row, render_loading)
    local selected_row = row
    if not util.present(selected_row) then
        M.clear_detail("Select a change to inspect its diff.", true)
        red.state.detail_suppressed = true
        if render_loading then
            M.render_dashboard()
        end
        return
    end
    local data = selected_row.data
    if not util.present(data) then
        M.clear_detail("Select a change to inspect its diff.", true)
        red.state.detail_suppressed = true
        if render_loading then
            M.render_dashboard()
        end
        return
    end
    local previous = util.text(red.state.detail_process)
    if previous ~= "" then
        red.process.kill(previous)
    end
    local changed_file = data.path ~= red.state.detail_rendered_path
        or data.section ~= red.state.detail_rendered_section
    if render_loading or changed_file then
        red.state.detail = { { { text = "Loading diff…", style = M.muted_style() } } }
        red.state.detail_document = nil
        red.state.detail_output = ""
    end
    red.state.detail_pending_output = ""
    red.state.detail_error = ""
    red.state.detail_status = "Loading " .. data.path .. "…"
    red.state.detail_path = data.path
    red.state.detail_section = data.section
    local args = git_commands.detail_diff_args(data.section, data.path)
    if data.section == "range" then
        if not red.state.range then
            return
        end
        args = range_diff.args(red.state.range, "patch", data.entry or data)
    elseif data.section == "commit" then
        args = {
            "show",
            "--format=",
            "--first-parent",
            "--find-renames",
            "--no-ext-diff",
            "--color=never",
            red.state.commit_view_oid,
            "--",
        }
        if util.present(data.entry) then
            local entry = data.entry
            if util.present(entry.original_path) then
                local original_path = entry.original_path
                table.insert(args, original_path)
            end
        end
        table.insert(args, data.path)
    end
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.state.detail_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.detail_event(event)
    end)
    if render_loading or changed_file then
        M.render_dashboard()
    end
end

function M.detail_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.detail_process then
            red.state.detail_pending_output = red.state.detail_pending_output .. line
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id == red.state.detail_process then
            local exit_code = 1
            if util.present(code) then
                local value = code
                exit_code = value
            end
            if exit_code == 0 or exit_code == 1 and red.state.detail_section == "untracked" then
                M.finish_detail()
            else
                M.fail_detail("git diff exited with code " .. exit_code)
            end
        end
    elseif util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.detail_process then
            red.state.detail_error = red.state.detail_error .. line
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        if process_id == red.state.detail_process then
            M.fail_detail(message)
        end
    end
end

function M.fail_detail(fallback)
    local message = red.text.trim(red.state.detail_error)
    if message == "" then
        message = fallback
    end
    red.state.detail_process = ""
    red.state.detail_status = "Diff failed · r retry"
    red.state.detail_document = nil
    red.state.detail = {
        {
            {
                text = "Could not load diff: " .. M.bounded_git_error(message),
                style = M.warning_style(),
            },
        },
    }
    M.render_dashboard()
end

function M.finish_detail()
    red.state.detail_process = ""
    red.state.detail_status = ""
    local output = util.text(red.state.detail_pending_output)
    local path = util.text(red.state.detail_path)
    local section = util.text(red.state.detail_section)
    if
        output == util.text(red.state.detail_output)
        and path == util.text(red.state.detail_rendered_path)
        and section == util.text(red.state.detail_rendered_section)
    then
        M.render_dashboard()
        return
    end
    red.state.detail_output = output
    red.state.detail_rendered_path = path
    red.state.detail_rendered_section = section
    if output == "" then
        local message = "No textual diff available."
        if section == "untracked" then
            message = "Empty file."
        end
        red.state.detail = { { { text = message, style = M.muted_style() } } }
        red.state.detail_document = nil
    else
        red.state.detail_document = M.detail_document(output, path, section)
        red.state.detail = red.array()
    end
    M.render_dashboard()
end

function M.detail_document(output, path, section)
    return git_patch.preview_document(output, path, section)
end

function M.detail_lines(output)
    if output == "" then
        return { { { text = "No textual diff available.", style = M.muted_style() } } }
    end
    local detail = red.array()
    local count = 0
    for _, line in ipairs(util.split(output, "\n")) do
        if count >= 1000 then
            return detail
        end
        local style = M.normal_style()
        if util.starts_with(line, "+") and not util.starts_with(line, "+++") then
            style = M.success_style()
        elseif util.starts_with(line, "-") and not util.starts_with(line, "---") then
            style = M.warning_style()
        elseif util.starts_with(line, "@@") then
            style = M.heading_style()
        end
        table.insert(detail, { { text = line, style = style } })
        count = count + 1
    end
    return detail
end

function M.run_row_action(row, action)
    local selected_row = row
    if not util.present(selected_row) then
        return
    end
    local data = selected_row.data
    if not util.present(data) then
        return
    end
    local args = red.array()
    if action == "add" then
        args = { "add", "--", data.path }
    elseif action == "restore-staged" then
        args = { "restore", "--staged", "--", data.path }
    else
        args = { "restore", "--worktree", "--", data.path }
        M.confirm_git("Discard change", data.path, args)
        return
    end
    local process_id =
        red.process.spawn { command = M.program, args = args, cwd = util.text(red.state.root, ".") }
    red.state.row_action_process = process_id
    red.state.row_action_error = ""
    red.on("process:" .. process_id, function(_, event)
        M.row_action_finished(event)
    end)
end

function M.row_action_finished(event)
    if util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.row_action_process and red.state.row_action_error == "" then
            red.state.row_action_error = line
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        if process_id == red.state.row_action_process then
            red.state.row_action_process = ""
            red.state.row_action_error = ""
            red.ui.message("Git action failed: " .. message)
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.row_action_process then
            return
        end
        local error = red.text.trim(red.state.row_action_error)
        red.state.row_action_process = ""
        red.state.row_action_error = ""
        local exit_code = 0
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code ~= 0 then
            if error ~= "" then
                red.ui.message(error)
            else
                red.ui.message("Git action failed with exit code " .. exit_code)
            end
            return
        end
        M.force_refresh()
    elseif util.kind(event) == "stdout" then
    end
end

function M.run_detail_action(event)
    if red.state.detail_process ~= "" or red.state.detail_timer ~= "" then
        red.ui.message("Wait for the current diff to finish loading")
        return
    end
    local line = event.detail_line
    if not util.present(line) then
        return
    end
    local action = event.action
    local hunk_action = action == "S" or action == "U" or action == "X"
    local normalized = red.text.lower(action)
    local section = util.text(line.data.section)
    if normalized == "s" and section ~= "unstaged" and section ~= "untracked" then
        red.ui.message("Stage actions require an unstaged change")
        return
    end
    if normalized == "u" and section ~= "staged" then
        red.ui.message("Unstage actions require a staged change")
        return
    end
    if normalized == "x" and section ~= "unstaged" then
        red.ui.message("Discard actions require an unstaged tracked change")
        return
    end
    local patch = util.text(red.state.detail_output)
    local selected = ""
    if hunk_action then
        local hunk_id = ""
        if util.present(line.hunk_id) then
            local value = line.hunk_id
            hunk_id = value
        end
        selected = M.patch_for_dashboard_hunk(patch, hunk_id)
    else
        if line.kind ~= "added" and line.kind ~= "removed" then
            if util.present(event.detail_selection) then
                local None = event.detail_selection
                red.ui.message("Select an added or removed line")
                return
            end
        end
        local start_index = util.integer(line.data.patch_index)
        local end_index = start_index
        if util.present(event.detail_selection) then
            local selection = event.detail_selection
            local document = red.state.detail_document
            if not util.present(document) then
                return
            end
            local first = util.integer(selection[1], event.detail_index)
            local last = util.integer(selection[2], event.detail_index)
            if first >= 0 and last < #document.lines then
                start_index = util.integer(document.lines[first + 1].data.patch_index, start_index)
                end_index = util.integer(document.lines[last + 1].data.patch_index, end_index)
            end
        end
        selected = M.patch_for_dashboard_range(patch, start_index, end_index)
    end
    if selected == "" then
        red.ui.message("No applicable Git change selected")
        return
    end
    if normalized == "x" then
        red.state.hunk_patch = selected
        red.ui.open_dynamic_picker("Discard selected changes", 490, {
            { id = "cancel", label = "Cancel", kind = "Cancel" },
            { id = "proceed", label = "Proceed", kind = "Destructive" },
        }, { status = util.text(line.data.path) .. " · this cannot be undone by Red" })
    elseif normalized == "s" then
        M.apply_hunk("stage", selected)
    else
        M.apply_hunk("unstage", selected)
    end
end

function M.patch_for_dashboard_hunk(patch, selected_id)
    local path = util.text(red.state.detail_path)
    return util.text(git_patch.dashboard_hunk(patch, path, selected_id), "")
end

function M.patch_for_dashboard_range(patch, start_index, end_index)
    return util.text(git_patch.dashboard_range(patch, start_index, end_index), "")
end

function M.confirm_git(title, impact, args)
    red.state.confirm_mode = "git"
    red.state.confirm_args = args
    M.open_confirmation(title, impact)
end

return M
