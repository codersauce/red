local red = require("red")
local util = red.util
local git_status = require("status")
local diff = require("range_diff")
local M = require("controller")

function M.render_dashboard()
    if not red.state.dashboard_open then
        return
    end
    local state = red.state.state
    local stats = red.state.stats
    local rows = red.array()
    local range = red.state.range
    if range then
        rows = M.append_section(rows, "Range", "range", range.entries, stats)
        if range.truncated or #rows == 0 then
            local message = range.truncated and "… range limited to 500 entries" or range.message
            rows[#rows + 1] = {
                id = "range-status",
                selectable = false,
                segments = { { text = message, style = M.muted_style() } },
            }
        end
    elseif red.state.commit_view_oid ~= "" then
        rows =
            M.append_section(rows, "Commit changes", "commit", red.state.commit_view_entries, stats)
        if red.state.commit_view_truncated then
            table.insert(rows, {
                id = "commit-truncated",
                selectable = false,
                segments = {
                    { text = "… commit limited to 500 entries", style = M.muted_style() },
                },
            })
        end
        if #rows == 0 then
            local message = "This commit has no file changes"
            if red.state.commit_view_process ~= "" then
                message = "Loading commit files…"
            elseif red.state.commit_view_error ~= "" then
                message = "Could not load commit: "
                    .. M.bounded_git_error(red.state.commit_view_error)
            end
            table.insert(rows, {
                id = "commit-empty",
                selectable = false,
                segments = { { text = message, style = M.muted_style() } },
            })
        end
    else
        if util.text(red.state.operation) ~= "" then
            table.insert(rows, {
                id = "section:operation",
                selectable = false,
                segments = {
                    {
                        text = "Ongoing " .. util.text(red.state.operation),
                        style = M.warning_style(),
                    },
                },
            })
        end
        rows = M.append_section(rows, "Conflicts", "conflicted", state.conflicted, stats)
        rows = M.append_section(rows, "Staged", "staged", state.staged, stats)
        rows = M.append_section(rows, "Unstaged", "unstaged", state.unstaged, stats)
        rows = M.append_section(rows, "Untracked", "untracked", state.untracked, stats)
        if util.boolean(state.truncated) then
            table.insert(rows, {
                id = "status-truncated",
                selectable = false,
                segments = {
                    { text = "… status limited to 500 entries", style = M.muted_style() },
                },
            })
        end
        if #rows == 0 then
            table.insert(rows, {
                id = "clean",
                selectable = false,
                segments = { { text = "Working tree clean", style = M.success_style() } },
            })
        end
    end
    local status = red.state.detail_status
    if red.state.status_error ~= "" then
        status = "Git status stale: " .. M.bounded_git_error(red.state.status_error)
    end
    red.ui.update_workspace("git-dashboard", {
        header = M.header_segments(state),
        rows = rows,
        detail = red.state.detail,
        detail_document = red.state.detail_document,
        paired_columns = range ~= nil,
        actions = M.dashboard_actions(),
        status = status,
        detail_title = red.state.detail_path,
    })
end

function M.dashboard_action(id, key, label, focus, sections, priority)
    local selection = ""
    if id == "activate" or id == "L" then
        selection = "item"
    end
    return {
        hint = { id = id, key = key, label = label, priority = priority },
        focus = focus,
        sections = sections,
        selection = selection,
        change_only = id == "s" or id == "u" or id == "x",
        hunk_only = id == "S" or id == "U" or id == "X",
    }
end

function M.dashboard_actions()
    if red.state.range then
        return {
            M.dashboard_action("q", "q", "back", "", red.array(), "essential"),
            M.dashboard_action("activate", "Enter", "open", "", red.array(), "primary"),
            M.dashboard_action("p", "p", "preview side", "detail", red.array(), "primary"),
            M.dashboard_action("L", "L", "full patch", "detail", red.array(), "secondary"),
            M.dashboard_action("r", "r", "refresh", "", red.array(), "secondary"),
        }
    end
    if red.state.commit_view_oid ~= "" then
        return {
            M.dashboard_action("q", "q", "back", "", red.array(), "essential"),
            M.dashboard_action("activate", "Enter", "open", "", red.array(), "primary"),
            M.dashboard_action("L", "L", "full patch", "detail", red.array(), "secondary"),
            M.dashboard_action("r", "r", "refresh", "", red.array(), "secondary"),
            M.dashboard_action("l", "l", "log", "rows", red.array(), "secondary"),
        }
    end
    return {
        M.dashboard_action("s", "s", "stage {scope}", "", { "unstaged", "untracked" }, "essential"),
        M.dashboard_action("u", "u", "unstage {scope}", "", { "staged" }, "essential"),
        M.dashboard_action(
            "S",
            "S",
            "stage hunk",
            "detail",
            { "unstaged", "untracked" },
            "primary"
        ),
        M.dashboard_action("U", "U", "unstage hunk", "detail", { "staged" }, "primary"),
        M.dashboard_action("activate", "Enter", "open", "", red.array(), "primary"),
        M.dashboard_action("L", "L", "full patch", "detail", red.array(), "secondary"),
        M.dashboard_action("x", "x", "discard {scope}…", "", { "unstaged" }, "secondary"),
        M.dashboard_action("X", "X", "discard hunk…", "detail", { "unstaged" }, "secondary"),
        M.dashboard_action("c", "c", "commit", "", red.array(), "secondary"),
        M.dashboard_action("r", "r", "refresh", "", red.array(), "secondary"),
        M.dashboard_action("f", "f", "fetch", "", red.array(), "secondary"),
        M.dashboard_action("p", "p", "push…", "", red.array(), "secondary"),
        M.dashboard_action("P", "P", "pull", "", red.array(), "secondary"),
        M.dashboard_action("y", "y", "safe sync", "", red.array(), "secondary"),
        M.dashboard_action("b", "b", "branches…", "", red.array(), "secondary"),
        M.dashboard_action("t", "t", "tags…", "", red.array(), "secondary"),
        M.dashboard_action("z", "z", "stashes…", "", red.array(), "secondary"),
        M.dashboard_action("w", "w", "worktrees…", "", red.array(), "secondary"),
        M.dashboard_action("e", "e", "remotes…", "", red.array(), "secondary"),
        M.dashboard_action("l", "l", "log", "rows", red.array(), "secondary"),
        M.dashboard_action("R", "R", "reset…", "", red.array(), "secondary"),
        M.dashboard_action("i", "i", "rebase…", "rows", red.array(), "secondary"),
        M.dashboard_action("o", "o", "operation…", "", red.array(), "secondary"),
        M.dashboard_action("$", "$", "command log", "rows", red.array(), "secondary"),
    }
end

function M.append_section(rows, title, section, entries, stats)
    if #entries == 0 then
        return rows
    end
    table.insert(rows, {
        id = "section:" .. section,
        selectable = false,
        segments = { { text = title .. "  " .. #entries, style = M.heading_style() } },
    })
    local status_style = M.section_style(section)
    local secondary_style = M.muted_style()
    local display_entries = git_status.display_entries(entries)
    local entry_index = 0
    for _, display in ipairs(display_entries) do
        local entry = entries[entry_index + 1]
        table.insert(rows, {
            id = section .. ":" .. entry.path,
            selectable = true,
            depth = 1,
            path = entry.path,
            segments = M.entry_path_segments(display, entry, secondary_style),
            right_segments = M.entry_stat_segments(display, section, status_style, stats),
            data = { section = section, path = entry.path, entry = entry },
        })
        entry_index = entry_index + 1
    end
    return rows
end

function M.entry_stat_segments(display, section, status_style, stats)
    local entry = display.entry
    local stat = stats[section .. ":" .. entry.path]
    if util.present(stat) then
        local added = util.text(stat.added, "0")
        local removed = util.text(stat.removed, "0")
        if added == "-" then
            return { { text = "binary  " .. display.label, style = status_style } }
        end
        return {
            {
                text = "+" .. added .. " −" .. removed .. "  " .. display.label,
                style = status_style,
            },
        }
    end
    return { { text = display.label, style = status_style } }
end

function M.refresh_stats()
    if red.state.stats_process ~= "" then
        red.process.kill(red.state.stats_process)
    end
    red.state.stats = {}
    red.state.stats_process = ""
    if red.state.range then
        M.start_stats("range")
        return
    end
    if red.state.commit_view_oid ~= "" then
        M.start_commit_stats()
        return
    end
    -- A full worktree diff can be as expensive as status. Only scan sections
    -- with tracked changes whose statistics can actually appear in the list.
    if #red.state.state.staged > 0 then
        M.start_stats("staged")
    elseif #red.state.state.unstaged > 0 then
        M.start_stats("unstaged")
    end
end

function M.start_commit_stats()
    local process_id = red.process.spawn {
        command = M.program,
        args = {
            "show",
            "--format=",
            "--first-parent",
            "--numstat",
            "-z",
            "--find-renames",
            red.state.commit_view_oid,
        },
        raw_output = true,
        cwd = red.state.root,
    }
    red.state.stats_process = process_id
    red.state.stats_section = "commit"
    red.state.stats_output = ""
    red.on("process:" .. process_id, function(_, event)
        M.stats_event(event)
    end)
end

function M.start_stats(section)
    local args = { "diff", "--numstat", "-z", "--no-ext-diff" }
    if section == "range" then
        args = diff.args(red.state.range, "stats")
    elseif section == "staged" then
        table.insert(args, "--cached")
    end
    local process_id = red.process.spawn {
        command = M.program,
        args = args,
        raw_output = true,
        cwd = red.state.root,
    }
    red.state.stats_process = process_id
    red.state.stats_section = section
    red.state.stats_output = ""
    red.on("process:" .. process_id, function(_, event)
        M.stats_event(event)
    end)
end

function M.stats_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.stats_process then
            red.state.stats_output = red.state.stats_output .. line
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        if process_id ~= red.state.stats_process then
            return
        end
        local section = red.state.stats_section
        local records = util.split(red.state.stats_output, "\x00")
        local stats = red.state.stats
        local index = 0
        while index < #records do
            local fields = util.split(records[index + 1], "\t")
            if #fields >= 3 then
                local path = fields[3]
                if path == "" and index + 2 < #records then
                    path = records[index + 2 + 1]
                    index = index + 2
                else
                    local part = 3
                    while part < #fields do
                        path = path .. "\t" .. fields[part + 1]
                        part = part + 1
                    end
                end
                stats[section .. ":" .. path] = { added = fields[1], removed = fields[2] }
            end
            index = index + 1
        end
        red.state.stats = stats
        red.state.stats_process = ""
        if
            section == "staged"
            and red.state.dashboard_open
            and red.state.commit_view_oid == ""
            and not red.state.range
            and #red.state.state.unstaged > 0
        then
            M.start_stats("unstaged")
        else
            M.render_dashboard()
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        if process_id == red.state.stats_process then
            red.state.stats_process = ""
        end
    elseif util.kind(event) == "stderr" then
    end
end

function M.entry_path_segments(display, entry, secondary_style)
    local segments = { { text = display.filename } }
    if display.parent ~= "" then
        table.insert(segments, { text = "  " .. display.parent, style = secondary_style })
    end
    if entry.kind == "renamed" or entry.kind == "copied" then
        if util.present(entry.original_path) then
            local original_path = entry.original_path
            table.insert(segments, { text = "  ← " .. original_path, style = secondary_style })
        end
    end
    return segments
end

function M.header_segments(state)
    local branch = util.text(state.head, "unborn")
    if branch == "(detached)" then
        branch = "detached " .. util.slice(util.text(state.oid), 0, 8)
    end
    local tracking = " (no upstream)"
    if util.text(state.upstream) ~= "" then
        tracking = " → " .. state.upstream
    end
    local segments = {
        { text = branch, style = M.branch_style() },
        { text = tracking, style = M.muted_style() },
        { text = "  ↑" .. state.ahead .. " ↓" .. state.behind, style = M.muted_style() },
        { text = M.operation_header(), style = M.warning_style() },
    }
    if red.state.range then
        table.insert(segments, { text = "  ·  " .. red.state.range.label, style = M.heading_style() })
    elseif red.state.commit_view_oid ~= "" then
        table.insert(
            segments,
            { text = "  ·  " .. red.state.commit_view_label, style = M.heading_style() }
        )
    end
    return segments
end

function M.operation_header()
    local operation = util.text(red.state.operation)
    if operation == "" then
        return ""
    end
    return "  " .. operation
end

function M.workspace_event(_, event)
    local row = event.row
    if
        event.focus == "rows"
        and (
            event.action == "up"
            or event.action == "down"
            or event.action == "page_up"
            or event.action == "page_down"
            or event.action == "half_page_up"
            or event.action == "half_page_down"
            or event.action == "first"
            or event.action == "last"
            or event.action == "mouse_up"
            or event.action == "mouse_down"
            or event.action == "filter_changed"
            or event.action == "mouse_click"
        )
    then
        M.schedule_detail(row)
        return
    end
    if
        event.action == "prefix"
        or event.action == "noop"
        or event.action == "focus_next"
        or event.action == "focus_previous"
        or event.action == "focus_rows"
        or event.action == "focus_detail"
        or event.action == "left"
        or event.action == "right"
        or event.action == "horizontal_start"
        or event.action == "horizontal_end"
        or event.action == "toggle_wrap"
        or event.action == "toggle_diff_highlights"
        or event.action == "visual"
        or event.action == "cancel_selection"
        or event.action == "previous_hunk"
        or event.action == "next_hunk"
    then
        return
    end
    if
        event.focus == "detail"
        and (
            event.action == "mouse_up"
            or event.action == "mouse_down"
            or event.action == "mouse_left"
            or event.action == "mouse_right"
            or event.action == "mouse_click"
        )
    then
        return
    end
    if event.action == "q" or event.action == "escape" then
        if red.state.range then
            M.close_range()
        elseif red.state.commit_view_oid ~= "" then
            M.close_commit_view()
        else
            M.close_dashboard()
        end
        return
    end
    if event.action == "r" then
        if red.state.range then
            M.open_range(red.state.range)
        elseif red.state.commit_view_oid ~= "" then
            M.open_commit_view(red.state.commit_view_oid, red.state.commit_view_label)
        else
            M.force_refresh()
        end
        return
    end
    if event.action == "$" then
        M.command_log()
        return
    end
    if event.action == "L" then
        red.buffers.scratch("[Git Diff].diff", red.state.detail_output, M.full_patch_opened)
        return
    end
    if event.action == "activate" and event.focus == "detail" then
        if util.present(event.detail_line) then
            local line = event.detail_line
            local target_line = 1
            if util.present(line.old_line) then
                local old_line = line.old_line
                target_line = old_line
            end
            if util.present(line.new_line) then
                local new_line = line.new_line
                target_line = new_line
            end
            red.editor.open_location {
                path = red.state.root .. "/" .. line.data.path,
                line = target_line - 1,
                column = 0,
            }
            M.close_dashboard()
            return
        end
    end
    if event.action == "activate" then
        if util.present(row) then
            local selected_row = row
            if util.present(selected_row.data) then
                local data = selected_row.data
                red.editor.open_location {
                    path = red.state.root .. "/" .. data.path,
                    line = 0,
                    column = 0,
                }
                M.close_dashboard()
                return
            end
        end
    end
    if red.state.range then
        if event.action == "p" and event.focus == "detail" then
            M.preview_range_side(event)
        end
        -- Mutating dashboard actions must never run against a range.
        return
    end
    if red.state.commit_view_oid ~= "" then
        if event.action == "l" then
            M.log_view()
        end
        return
    end
    if
        event.focus == "detail"
        and (
            event.action == "s"
            or event.action == "u"
            or event.action == "x"
            or event.action == "S"
            or event.action == "U"
            or event.action == "X"
        )
    then
        M.run_detail_action(event)
    elseif event.action == "s" then
        M.run_row_action(row, "add")
    elseif event.action == "u" then
        M.run_row_action(row, "restore-staged")
    elseif event.action == "x" then
        M.run_row_action(row, "restore-worktree")
    elseif event.action == "c" then
        M.commit_menu()
    elseif event.action == "f" then
        M.run_simple_git { "fetch", "--prune" }
    elseif event.action == "p" then
        M.push_menu()
    elseif event.action == "P" then
        M.run_simple_git { "pull", "--ff-only" }
    elseif event.action == "y" then
        M.safe_sync()
    elseif event.action == "?" then
        M.help_menu()
    elseif event.action == "b" then
        M.branch_menu()
    elseif event.action == "t" then
        M.tag_menu()
    elseif event.action == "z" then
        M.stash_menu()
    elseif event.action == "w" then
        M.worktree_menu()
    elseif event.action == "e" then
        M.remote_menu()
    elseif event.action == "l" then
        M.log_view()
    elseif event.action == "R" then
        M.reset_menu()
    elseif event.action == "i" then
        M.interactive_rebase()
    elseif event.action == "o" then
        M.operation_menu()
    end
end

red.on("workspace:event:git-dashboard", M.workspace_event)

function M.full_patch_opened(event)
    M.close_dashboard()
end

function M.cancel_detail_timer()
    local timer = util.text(red.state.detail_timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.detail_timer = ""
    red.state.pending_detail_row = nil
end

function M.schedule_detail(row)
    M.cancel_detail_timer()
    local selected_row = row
    if not util.present(selected_row) then
        M.show_detail(nil, true)
        return
    end
    local data = selected_row.data
    if not util.present(data) then
        M.show_detail(nil, true)
        return
    end
    red.state.detail_suppressed = false
    if data.path == red.state.detail_path and data.section == red.state.detail_section then
        return
    end
    red.state.pending_detail_row = selected_row
    red.state.detail_timer = red.time.set_timeout(60)
end

return M
