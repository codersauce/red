local red = require("red")
local util = red.util
local git_status = require("status")
local M = require("controller")

function M.open_commit_view(oid, label)
    M.stop_range()
    local previous = util.text(red.state.commit_view_process)
    if previous ~= "" then
        red.process.kill(previous)
    end
    local stats_process = util.text(red.state.stats_process)
    if stats_process ~= "" then
        red.process.kill(stats_process)
    end
    M.clear_detail("Loading commit files…", true)
    red.state.commit_view_oid = oid
    red.state.commit_view_label = label
    red.state.commit_view_entries = red.array()
    red.state.commit_view_truncated = false
    red.state.commit_view_output = ""
    red.state.commit_view_error = ""
    red.state.detail_suppressed = false
    red.state.stats = {}
    red.state.stats_process = ""
    local args =
        { "show", "--format=", "--first-parent", "--name-status", "-z", "--find-renames", oid }
    M.record_command(args)
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.state.commit_view_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.commit_view_event(event)
    end)
    M.render_dashboard()
end

function M.commit_view_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_view_process then
            red.state.commit_view_output = red.state.commit_view_output .. line
        end
    elseif util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_view_process then
            red.state.commit_view_error = red.state.commit_view_error .. line
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.commit_view_process then
            return
        end
        red.state.commit_view_process = ""
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code ~= 0 then
            if red.state.commit_view_error == "" then
                red.state.commit_view_error = "git show exited with code " .. exit_code
            end
            M.clear_detail("Could not load commit changes.", true)
            M.render_dashboard()
            return
        end
        local files = git_status.parse_commit_files(red.state.commit_view_output)
        red.state.commit_view_entries = files.entries
        red.state.commit_view_truncated = files.truncated
        M.refresh_selected_detail(true)
        M.refresh_stats()
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        if process_id == red.state.commit_view_process then
            red.state.commit_view_process = ""
            red.state.commit_view_error = message
            M.clear_detail("Could not load commit changes.", true)
            M.render_dashboard()
        end
    end
end

function M.close_commit_view()
    local process_id = util.text(red.state.commit_view_process)
    if process_id ~= "" then
        red.process.kill(process_id)
    end
    local stats_process = util.text(red.state.stats_process)
    if stats_process ~= "" then
        red.process.kill(stats_process)
    end
    M.clear_detail("Select a change to inspect its diff.", true)
    red.state.commit_view_oid = ""
    red.state.commit_view_label = ""
    red.state.commit_view_entries = red.array()
    red.state.commit_view_truncated = false
    red.state.commit_view_process = ""
    red.state.commit_view_output = ""
    red.state.commit_view_error = ""
    red.state.detail_suppressed = false
    red.state.stats = {}
    red.state.stats_process = ""
    M.refresh_selected_detail(true)
    M.force_refresh()
end

function M.rebase_item_selected(value)
    if value == "Cancel rebase" then
        return
    end
    local commits = red.state.rebase_commits
    local index = util.integer(red.state.rebase_index)
    local commit = commits[index + 1]
    red.state.rebase_todo =
        util.append(red.state.rebase_todo, value .. " " .. commit.oid .. " " .. commit.subject)
    red.state.rebase_index = index + 1
    M.show_rebase_choice()
end

function M.render_error(message)
    if red.state.dashboard_open then
        M.clear_detail("Repository status unavailable.", true)
        red.ui.update_workspace("git-dashboard", {
            rows = {
                {
                    id = "git-error",
                    selectable = false,
                    segments = { { text = message, style = M.warning_style() } },
                },
            },
            actions = { M.dashboard_action("r", "r", "retry", "", red.array(), "essential") },
            status = "Git status failed",
        })
    end
end

function M.normal_style()
    local info = red.state.info
    if not util.present(info) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    local style = info.theme.style
    if not util.present(style) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    return style
end

function M.muted_style()
    local info = red.state.info
    if not util.present(info) then
        return M.normal_style()
    end
    local ui = info.theme.ui_style
    if not util.present(ui) then
        return M.normal_style()
    end
    local style = ui.muted
    if not util.present(style) then
        return M.normal_style()
    end
    style.bg = red.json.null
    return style
end

function M.heading_style()
    local info = red.state.info
    if not util.present(info) then
        local style = M.normal_style()
        style.bold = true
        return style
    end
    local ui = info.theme.ui_style
    if not util.present(ui) then
        local style = M.normal_style()
        style.bold = true
        return style
    end
    local style = ui.popup_title
    if not util.present(style) then
        style = M.normal_style()
    end
    style.bold = true
    style.bg = red.json.null
    return style
end

function M.branch_style()
    return M.heading_style()
end

function M.success_style()
    local style = M.normal_style()
    local info = red.state.info
    if not util.present(info) then
        return style
    end
    local colors = info.theme.colors
    if not util.present(colors) then
        return style
    end
    local color = colors["gitDecoration.addedResourceForeground"]
    if not util.present(color) then
        color = colors["editorGutter.addedBackground"]
    end
    if not util.present(color) then
        color = colors["terminal.ansiGreen"]
    end
    if util.present(color) then
        style.fg = color
    end
    return style
end

function M.warning_style()
    local style = M.normal_style()
    local info = red.state.info
    if not util.present(info) then
        return style
    end
    local colors = info.theme.colors
    if not util.present(colors) then
        return style
    end
    local color = colors["gitDecoration.deletedResourceForeground"]
    if not util.present(color) then
        color = colors["editorGutter.deletedBackground"]
    end
    if not util.present(color) then
        color = colors["terminal.ansiRed"]
    end
    if util.present(color) then
        style.fg = color
    end
    return style
end

function M.section_style(section)
    if section == "staged" then
        return M.success_style()
    end
    if section == "conflicted" then
        return M.warning_style()
    end
    return M.normal_style()
end

function M.hunk_previous()
    M.begin_hunk_action("previous")
end

red.command {
    name = "GitHunkPrevious",
    title = "Previous Git hunk",
    category = "Git",
    description = "Move to the previous changed hunk",
    aliases = { "previous change" },
    run = M.hunk_previous,
}

function M.hunk_next()
    M.begin_hunk_action("next")
end

red.command {
    name = "GitHunkNext",
    title = "Next Git hunk",
    category = "Git",
    description = "Move to the next changed hunk",
    aliases = { "next change" },
    run = M.hunk_next,
}

function M.hunk_stage()
    M.begin_hunk_action("stage")
end

red.command {
    name = "GitHunkStage",
    title = "Stage Git hunk",
    category = "Git",
    description = "Stage the changed hunk under the cursor",
    aliases = { "stage change" },
    run = M.hunk_stage,
}

function M.hunk_unstage()
    M.begin_hunk_action("unstage")
end

red.command {
    name = "GitHunkUnstage",
    title = "Unstage Git hunk",
    category = "Git",
    description = "Unstage the changed hunk under the cursor",
    aliases = { "unstage change" },
    run = M.hunk_unstage,
}

function M.hunk_reset()
    M.begin_hunk_action("reset")
end

red.command {
    name = "GitHunkReset",
    title = "Reset Git hunk",
    category = "Git",
    description = "Discard the changed hunk under the cursor",
    aliases = { "discard change" },
    run = M.hunk_reset,
}

return M
