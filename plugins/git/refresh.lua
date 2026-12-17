local red = require("red")
local util = red.util
local git_commands = require("commands")
local M = require("controller")

function M.initialize_git()
    red.editor.info(M.git_info_loaded)
    M.schedule_poll()
end

red.lifecycle("activate", M.initialize_git)

function M.empty_state()
    return {
        head = "",
        oid = "",
        upstream = "",
        ahead = 0,
        behind = 0,
        stash_count = 0,
        staged = red.array(),
        unstaged = red.array(),
        untracked = red.array(),
        conflicted = red.array(),
        truncated = false,
    }
end

function M.dashboard()
    if red.state.dashboard_open then
        M.close_dashboard()
        return
    end
    red.state.dashboard_open = true
    red.state.detail_suppressed = false
    red.ui.open_workspace("git-dashboard", {
        title = "Git",
        detail_ratio = 58,
        min_two_pane_width = 96,
        detail_wrap = true,
        notify_detail_navigation = false,
    })
    M.force_refresh()
end

red.command {
    name = "GitDashboard",
    title = "Open Git dashboard",
    category = "Git",
    description = "Inspect and manage workspace changes",
    aliases = { "source control", "status" },
    scope = "global",
    run = M.dashboard,
}

function M.close_dashboard()
    M.stop_range()
    M.cancel_detail_timer()
    local commit_process = util.text(red.state.commit_view_process)
    if commit_process ~= "" then
        red.process.kill(commit_process)
    end
    if red.state.stats_process ~= "" then
        red.process.kill(red.state.stats_process)
        red.state.stats_process = ""
    end
    local detail_process = util.text(red.state.detail_process)
    if detail_process ~= "" then
        red.process.kill(detail_process)
        red.state.detail_process = ""
    end
    red.state.dashboard_open = false
    red.state.commit_view_oid = ""
    red.state.commit_view_label = ""
    red.state.commit_view_entries = red.array()
    red.state.commit_view_truncated = false
    red.state.commit_view_process = ""
    red.state.commit_view_output = ""
    red.state.commit_view_error = ""
    red.ui.close_workspace("git-dashboard")
end

function M.schedule_poll()
    red.time.cancel_timeout(red.state.poll_timer)
    red.state.poll_timer = red.time.set_timeout(red.state.poll_delay_ms)
end

function M.git_directory_changed(_, event)
    M.force_refresh()
end

red.on("filesystem:changed:1502", M.git_directory_changed)

function M.schedule_refresh(_, event)
    red.state.refresh_forced = true
    local timer = util.text(red.state.refresh_timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.refresh_timer = red.time.set_timeout(120)
end

-- Status and gutter diffs read files on disk. In-memory edits do not change
-- either input and must not push back an already scheduled save refresh.
red.on("file:external_change", M.schedule_refresh)
red.on("file:reloaded", M.schedule_refresh)
red.on("file:opened", M.schedule_refresh)
red.on("file:saved", M.schedule_refresh)
red.on("window:buffer_changed", M.schedule_refresh)
red.on("window:focus_changed", M.schedule_refresh)

function M.timeout_callback(_, event)
    if event.timer_id == red.state.git_task_busy_timer then
        red.state.git_task_busy_timer = ""
        if util.text(red.state.git_task_process) ~= "" then
            M.show_git_progress(util.text(red.state.git_task_start_message, "Working…"))
        end
        return
    end
    if event.timer_id == red.state.git_task_done_timer then
        red.state.git_task_done_timer = ""
        red.ui.remove_overlay("git-operation-progress")
        return
    end
    if event.timer_id == red.state.push_done_timer then
        red.state.push_done_timer = ""
        red.ui.remove_overlay("git-push-progress")
        return
    end
    if event.timer_id == red.state.detail_timer then
        red.state.detail_timer = ""
        local row = red.state.pending_detail_row
        red.state.pending_detail_row = nil
        M.show_detail(row, true)
        return
    end
    if event.timer_id == red.state.refresh_timer then
        red.state.refresh_timer = ""
        M.refresh()
        return
    end
    if event.timer_id ~= "" and event.timer_id == red.state.poll_timer then
        red.state.poll_timer = ""
        if red.state.process == "" then
            M.refresh()
        end
    end
end

red.on("timeout:callback", M.timeout_callback)

function M.force_refresh()
    red.state.refresh_forced = true
    M.refresh()
end

red.command {
    name = "GitRefresh",
    title = "Refresh Git status",
    category = "Git",
    description = "Refresh workspace Git information",
    aliases = { "status" },
    run = M.force_refresh,
}

function M.refresh()
    if red.state.process ~= "" then
        red.state.refresh_pending = true
        return
    end
    red.time.cancel_timeout(red.state.refresh_timer)
    red.state.refresh_timer = ""
    red.state.refresh_pending = false
    red.state.status_pending_output = ""
    red.state.status_started_ms = red.time.now()
    red.state.status_forced = red.state.refresh_forced or red.state.status_error ~= ""
    red.state.refresh_forced = false
    -- Keep a bounded retry armed if SpawnProcess throws before returning an ID.
    local retry_delay = red.state.poll_delay_ms * 2
    local retry_limit = 60000
    if retry_delay > retry_limit then
        retry_delay = retry_limit
    end
    red.state.poll_delay_ms = retry_delay
    M.schedule_poll()
    local process_id = red.process.spawn {
        command = M.program,
        args = git_commands.status_args(),
        env = {
            GIT_PAGER = "cat",
            GIT_OPTIONAL_LOCKS = "0",
            GIT_TERMINAL_PROMPT = "0",
            LC_ALL = "C",
        },
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.time.cancel_timeout(red.state.poll_timer)
    red.state.process = process_id
    red.state.poll_timer = ""
    red.state.status_error = ""
    red.on("process:" .. process_id, function(_, event)
        M.status_event(event)
    end)
end

function M.git_cwd_loaded(event)
    local cwd = util.text(event.value, ".")
    if cwd ~= red.state.root then
        M.cancel_status()
        if red.state.capture_process ~= "" then
            red.process.kill(red.state.capture_process)
            red.state.capture_process = ""
        end
        red.workspace.unwatch(1502)
        red.state.state = M.empty_state()
        red.state.status_initialized = false
        red.state.status_output = ""
        red.state.refresh_forced = true
        red.state.poll_delay_ms = 5000
        red.state.watch_path = ""
        M.schedule_poll()
    end
    red.state.root = cwd
    M.capture_git("root", { "rev-parse", "--show-toplevel" })
end

red.configure("cwd", function(_, event)
    M.git_cwd_loaded(event)
end)

function M.git_config_loaded(_, event)
    local config = event.value
    red.state.executable = util.text(config.executable, "red")
    local options = config.plugin_config.git
    if not util.present(options) then
        return
    end
    M.merge_sign_glyphs(false, options.signs)
    M.merge_sign_glyphs(true, options.staged_signs)
    M.merge_sign_glyphs(true, options.signs_staged)
    local generation = options.commit_generation
    if util.present(generation) then
        local count = util.integer(generation.history_count, 20)
        if count < 0 then
            count = 0
        end
        if count > 50 then
            count = 50
        end
        red.state.commit_history_count = count
    end
end

red.configure(M.git_config_loaded)

function M.merge_sign_glyphs(staged, configured)
    if not util.present(configured) then
        return
    end
    local glyphs = red.state.sign_glyphs
    if staged then
        glyphs = red.state.staged_sign_glyphs
    end
    for _, kind in ipairs { "add", "change", "delete", "topdelete", "changedelete" } do
        local value = M.configured_sign_glyph(configured, kind)
        if value ~= "" then
            glyphs = M.with_sign_glyph(glyphs, kind, value)
        end
    end
    if staged then
        red.state.staged_sign_glyphs = glyphs
    else
        red.state.sign_glyphs = glyphs
    end
end

function M.configured_sign_glyph(configured, kind)
    if kind == "add" then
        return util.text(configured.add)
    end
    if kind == "change" then
        return util.text(configured.change)
    end
    if kind == "delete" then
        return util.text(configured.delete)
    end
    if kind == "topdelete" then
        return util.text(configured.topdelete)
    end
    return util.text(configured.changedelete)
end

function M.with_sign_glyph(glyphs, kind, value)
    if kind == "add" then
        glyphs.add = value
    elseif kind == "change" then
        glyphs.change = value
    elseif kind == "delete" then
        glyphs.delete = value
    elseif kind == "topdelete" then
        glyphs.topdelete = value
    else
        glyphs.changedelete = value
    end
    return glyphs
end

function M.git_info_loaded(info)
    red.state.info = info
    M.render_dashboard()
end

function M.git_theme_changed(_, event)
    red.editor.info(M.git_theme_info_loaded)
end

red.on("theme:changed", M.git_theme_changed)

function M.git_theme_info_loaded(info)
    M.git_info_loaded(info)
    red.editor.windows(M.sign_windows_loaded)
end

function M.watch_git_directory(git_dir)
    local path = git_dir
    if not util.starts_with(path, "/") then
        path = util.text(red.state.root, ".") .. "/" .. path
    end
    local previous = util.text(red.state.watch_path)
    if previous ~= "" and previous ~= path then
        red.workspace.unwatch(1502)
    end
    if previous ~= path then
        red.state.watch_path = path
        red.workspace.watch(path, 1502, false, 1000)
    end
end

function M.status_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.process then
            red.state.status_pending_output = line
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        if process_id == red.state.process then
            red.state.status_error = message
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.process then
            return
        end
        local exit_code = -1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        M.finish_status(exit_code)
    elseif util.kind(event) == "stderr" then
    end
end

function M.finish_status(exit_code)
    local current = util.copy(red.state)
    local now = red.time.now()
    local elapsed = now - current.status_started_ms
    local successful = exit_code == 0 and current.status_error == ""
    local changed = not current.status_initialized
        or current.status_pending_output ~= current.status_output
    local delay = 5000
    if not successful or not changed and not current.status_forced then
        delay = current.poll_delay_ms
    end
    -- Nine milliseconds of cooldown per millisecond spent scanning targets a
    -- 10% background duty cycle, independent of repository size or CPU count.
    local cost_delay = elapsed * 9
    if delay < cost_delay then
        delay = cost_delay
    end
    red.state.process = ""
    red.state.poll_delay_ms = delay
    -- Rendering or follow-up work can fail independently of the scan. Keep
    -- polling alive even if one of those callbacks throws.
    M.schedule_poll()
    red.log(
        "[git-status] completed elapsed_ms="
            .. elapsed
            .. " success="
            .. tostring(successful)
            .. " next_poll_ms="
            .. delay
    )
    if successful then
        M.update_status(current.status_pending_output, current.status_forced)
    else
        local error = current.status_error
        if error == "" then
            error = "git status exited with " .. exit_code
        end
        red.state.status_error = error
        if current.status_initialized then
            M.render_dashboard()
        else
            M.render_error(error)
        end
    end
    -- A callback such as safe-sync can already have started the next scan.
    if red.state.process ~= "" then
        return
    end
    if red.state.refresh_pending then
        M.refresh()
    end
end

function M.cancel_status()
    red.time.cancel_timeout(red.state.refresh_timer)
    red.time.cancel_timeout(red.state.poll_timer)
    local process = red.state.process
    red.state.process = ""
    red.state.refresh_pending = false
    red.state.status_pending_output = ""
    red.state.status_error = ""
    red.state.refresh_timer = ""
    red.state.poll_timer = ""
    if process ~= "" then
        red.process.kill(process)
    end
end

function M.update_status(output, forced)
    local initialized = red.state.status_initialized
    local changed = not initialized or output ~= util.text(red.state.status_output)
    red.state.status_initialized = true
    if changed then
        red.state.status_output = output
        red.state.state = M.parse_status(output)
    end
    local refresh_detail = changed or forced
    if refresh_detail then
        red.state.idle_polls = 0
    else
        local idle_polls = util.integer(red.state.idle_polls) + 1
        red.state.idle_polls = idle_polls
        if idle_polls >= 6 then
            red.state.idle_polls = 0
            refresh_detail = true
        end
    end
    if refresh_detail then
        M.refresh_selected_detail(false)
    end
    local safe_sync_pending = red.state.safe_sync_pending
    if changed or forced then
        M.render_dashboard()
        if red.state.dashboard_open and red.state.commit_view_oid == "" and not red.state.range then
            M.refresh_stats()
        end
    end
    if changed or forced then
        red.editor.windows(M.sign_windows_loaded)
    end
    if changed and (red.state.dashboard_open or safe_sync_pending) then
        M.detect_operation()
    end
    if safe_sync_pending then
        red.state.safe_sync_pending = false
        M.safe_sync_after_refresh()
    end
end

function M.refresh_selected_detail(render_loading)
    if not red.state.dashboard_open or red.state.detail_suppressed or red.state.range then
        return
    end
    local path = util.text(red.state.detail_path)
    if red.state.commit_view_oid ~= "" then
        if red.state.commit_view_process ~= "" then
            return
        end
        local entries = red.state.commit_view_entries
        if #entries == 0 then
            M.clear_detail("This commit has no file changes.", true)
            if render_loading then
                M.render_dashboard()
            end
            return
        end
        local entry = entries[1]
        for _, candidate in ipairs(entries) do
            if candidate.path == path then
                entry = candidate
            end
        end
        M.show_detail(
            { data = { section = "commit", path = entry.path, entry = entry } },
            render_loading
        )
        return
    end
    local state = red.state.state
    if path == "" then
        for _, section in ipairs { "conflicted", "staged", "unstaged", "untracked" } do
            local entries = M.section_entries(state, section)
            if #entries > 0 then
                local entry = entries[1]
                M.show_detail(
                    { data = { section = section, path = entry.path, entry = entry } },
                    render_loading
                )
                return
            end
        end
        M.clear_detail("Working tree clean.", true)
        return
    end
    local preferred_section = util.text(red.state.detail_section)
    if preferred_section ~= "" then
        for _, entry in ipairs(M.section_entries(state, preferred_section)) do
            if entry.path == path then
                M.show_detail(
                    { data = { section = preferred_section, path = path, entry = entry } },
                    render_loading
                )
                return
            end
        end
    end
    for _, section in ipairs { "conflicted", "staged", "unstaged", "untracked" } do
        if section == preferred_section then
            goto continue_1
        end
        for _, entry in ipairs(M.section_entries(state, section)) do
            if entry.path == path then
                M.show_detail(
                    { data = { section = section, path = path, entry = entry } },
                    render_loading
                )
                return
            end
        end
        ::continue_1::
    end
    M.clear_detail("The selected file has no remaining changes.", false)
    if render_loading then
        M.render_dashboard()
    end
end

function M.section_entries(state, section)
    if section == "conflicted" then
        return state.conflicted
    end
    if section == "staged" then
        return state.staged
    end
    if section == "unstaged" then
        return state.unstaged
    end
    if section == "untracked" then
        return state.untracked
    end
    return red.array()
end

return M
