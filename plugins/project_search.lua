-- Find in Files remembers filters per checkout and query history per search directory.
local red = require("red")
local util = red.util
local M = {}

function M.initial_state()
    return {
        cwd = ".",
        history_by_cwd = {},
        history = red.array(),
        history_index = -1,
        history_draft = "",
        items = red.array(),
        request = 0,
        query = "",
        debounce = "",
        running = false,
        error = "",
        hidden = false,
        ignored = false,
        follow = false,
        regex = true,
        preview = true,
        truncated = false,
        panel_open = false,
    }
end

function M.project_search()
    M.close_search_picker()
    M.cancel_search()
    red.state = M.initial_state()
    red.config.read("cwd", M.cwd_loaded)
end

red.command {
    name = "ProjectSearch",
    title = "Search project",
    category = "Search",
    description = "Find text across the workspace",
    aliases = { "fff", "find text" },
    scope = "global",
    run = M.project_search,
}

function M.cwd_loaded(event)
    local cwd = util.text(event.value, ".")
    red.state.cwd = cwd
    red.storage.read("history_by_cwd", M.history_loaded)
end

function M.history_loaded(event)
    local history_by_cwd = event.value
    if not util.present(history_by_cwd) then
        history_by_cwd = {}
    end
    red.state.history_by_cwd = history_by_cwd
    local history = history_by_cwd[util.text(red.state.cwd, ".")]
    if not util.present(history) then
        history = red.array()
    end
    red.state.history = history
    red.storage.read("filters", M.filters_loaded)
end

function M.filters_loaded(event)
    local filters = event.value
    if util.present(filters) then
        red.state.hidden = util.boolean(filters["hidden"])
        red.state.ignored = util.boolean(filters["ignored"])
        red.state.follow = util.boolean(filters["follow"])
        red.state.regex = util.boolean(filters["regex"], true)
    end
    local handle = red.ui.open_picker("Find in Files", red.array(), {
        external_filter = true,
        placeholder = "Search workspace files",
        status = M.status_text(),
        badges = M.badges(),
        actions = {
            { action = "open_horizontal", key = "Ctrl-s", label = "Open horizontal split" },
            { action = "open_vertical", key = "Ctrl-v", label = "Open vertical split" },
            { action = "export", key = "Ctrl-q", label = "Export results" },
            { action = "toggle_regex", key = "Alt-r", label = "Toggle regex" },
            { action = "toggle_hidden", key = "Alt-h", label = "Toggle hidden" },
            { action = "toggle_ignored", key = "Alt-i", label = "Toggle ignored" },
            { action = "toggle_follow", key = "Alt-f", label = "Toggle symlink following" },
            { action = "toggle_all", key = "Ctrl-e", label = "Toggle hidden and ignored" },
            { action = "reset_filters", key = "F6", label = "Reset filters" },
            { action = "toggle_preview", key = "Alt-p / F4", label = "Toggle preview" },
            { action = "history_back", key = "Ctrl-h", label = "Previous search" },
            { action = "history_forward", key = "Ctrl-l", label = "Next search" },
        },
    }, {
        query = M.search_query,
        action = M.picker_action,
        selected = M.open_current,
        cancelled = M.picker_cancelled,
    })
    red.state.picker = handle
end

function M.search_query(query)
    red.state.history_index = -1
    red.state.history_draft = query
    M.prepare_search(query)
    if query ~= "" then
        red.state.debounce = red.time.set_timeout(100)
    end
end

function M.prepare_search(query)
    M.cancel_search()
    red.state.query = query
    red.state.items = red.array()
    red.state.error = ""
    red.state.truncated = false
    red.state.running = query ~= ""
    M.refresh_picker()
end

function M.timeout_callback(_, event)
    if event.timer_id == red.state.debounce then
        red.state.debounce = ""
        M.request_matches()
    end
end

red.on("timeout:callback", M.timeout_callback)

function M.run_search(query)
    M.prepare_search(query)
    M.request_matches()
end

function M.request_matches()
    local current = util.copy(red.state)
    if current.query == "" then
        return
    end
    local request = red.workspace.search_content({
        pattern = current.query,
        regex = current.regex,
        hidden = current.hidden,
        ignored = current.ignored,
        follow = current.follow,
        preview = current.preview,
    }, M.search_completed)
    red.state.request = request
end

function M.first_match(_, event)
    if event.request_id ~= red.state.request then
        return
    end
    red.state.items = { M.with_preview(event.item, red.state.preview) }
    M.refresh_picker()
end

red.on("workspace_search:first_match", M.first_match)

function M.search_completed(result, request_id)
    if request_id ~= red.state.request then
        return
    end
    red.state.request = 0
    red.state.running = false
    red.state.error = result.error
    red.state.truncated = result.truncated or #result.items < result.total
    red.state.items = result.items
    if result.preview_enabled ~= red.state.preview then
        M.rebuild_items()
    else
        M.refresh_picker()
    end
end

function M.cancel_search()
    local current = util.copy(red.state)
    if current.debounce ~= "" then
        red.time.cancel_timeout(current.debounce)
    end
    if current.request ~= 0 then
        red.workspace.cancel_search(current.request)
    end
    red.state.debounce = ""
    red.state.request = 0
end

function M.refresh_picker()
    local handle = red.state.picker
    if not util.present(handle) then
        return
    end
    red.ui.update_picker_items(handle, red.state.items)
    red.ui.update_picker_status(handle, M.status_text())
    red.ui.update_picker_badges(handle, M.badges())
end

function M.badges()
    local badges = red.array()
    if not red.state.regex then
        table.insert(badges, "literal")
    end
    if red.state.hidden then
        table.insert(badges, "+hidden")
    end
    if red.state.ignored then
        table.insert(badges, "+ignored")
    end
    if red.state.follow then
        table.insert(badges, "+symlinks")
    end
    return badges
end

function M.status_text()
    local error = util.text(red.state.error)
    if error ~= "" then
        return error
    end
    local count = #red.state.items
    if red.state.running then
        return "Searching (" .. count .. "/500)"
    end
    if util.text(red.state.query) == "" then
        return "Type to search"
    end
    local status = count .. " matches"
    if red.state.truncated then
        status = status .. " (limit reached)"
    end
    return status
end

function M.picker_action(event)
    if event.action == "open_horizontal" then
        M.open_item(event.item, "horizontal")
    elseif event.action == "open_vertical" then
        M.open_item(event.item, "vertical")
    elseif event.action == "export" then
        M.export_results()
    elseif event.action == "toggle_regex" then
        red.state.regex = not red.state.regex
        M.filters_changed()
    elseif event.action == "toggle_hidden" then
        red.state.hidden = not red.state.hidden
        M.filters_changed()
    elseif event.action == "toggle_ignored" then
        red.state.ignored = not red.state.ignored
        M.filters_changed()
    elseif event.action == "toggle_follow" then
        red.state.follow = not red.state.follow
        M.filters_changed()
    elseif event.action == "toggle_all" then
        local enabled = not red.state.hidden
        red.state.hidden = enabled
        red.state.ignored = enabled
        M.filters_changed()
    elseif event.action == "reset_filters" then
        local defaults = M.initial_state()
        red.state.hidden = defaults.hidden
        red.state.ignored = defaults.ignored
        red.state.follow = defaults.follow
        red.state.regex = defaults.regex
        M.filters_changed()
    elseif event.action == "toggle_preview" then
        red.state.preview = not red.state.preview
        M.rebuild_items()
    elseif event.action == "history_back" then
        M.move_history(1)
    elseif event.action == "history_forward" then
        M.move_history(-1)
    end
end

function M.filters_changed()
    local current = util.copy(red.state)
    red.storage.set("filters", {
        hidden = current.hidden,
        ignored = current.ignored,
        follow = current.follow,
        regex = current.regex,
    })
    M.run_search(util.text(current.query))
end

function M.open_current(item)
    M.open_item(item, "current")
end

function M.open_item(item, target)
    if not util.present(item) then
        return
    end
    M.remember_query()
    M.cancel_search()
    M.close_search_picker()
    red.editor.open_location(util.get(item, "data", "location"), target)
end

function M.remember_query()
    local query = red.text.trim(util.text(red.state.query))
    if query == "" then
        return
    end
    local history = { query }
    for _, entry in ipairs(red.state.history) do
        if entry ~= query and #history < 100 then
            table.insert(history, entry)
        end
    end
    red.state.history = history
    local history_by_cwd = red.state.history_by_cwd
    history_by_cwd[util.text(red.state.cwd, ".")] = history
    red.state.history_by_cwd = history_by_cwd
    red.storage.set("history_by_cwd", history_by_cwd)
end

function M.move_history(delta)
    local history = red.state.history
    if #history == 0 then
        return
    end
    local index = util.integer(red.state.history_index, -1)
    if index == -1 and delta > 0 then
        red.state.history_draft = util.text(red.state.query)
    end
    index = index + delta
    if index < -1 then
        index = -1
    end
    if index >= #history then
        index = #history - 1
    end
    red.state.history_index = index
    local query = util.text(red.state.history_draft)
    if index >= 0 then
        query = util.text(history[index + 1])
    end
    local handle = red.state.picker
    if not util.present(handle) then
        return
    end
    red.ui.update_picker_query(handle, query)
    M.run_search(query)
end

function M.with_preview(item, enabled)
    if enabled then
        item.preview = util.get(item, "data", "preview")
    else
        item.preview = red.json.null
    end
    return item
end

function M.rebuild_items()
    local current = util.copy(red.state)
    local rebuilt = red.array()
    for _, item in ipairs(current.items) do
        table.insert(rebuilt, M.with_preview(item, current.preview))
    end
    red.state.items = rebuilt
    M.refresh_picker()
end

function M.export_results()
    M.export_results_panel(true)
end

function M.export_results_panel(focus)
    local rows = red.array()
    for _, item in ipairs(red.state.items) do
        table.insert(rows, {
            id = item.id,
            path = util.get(item, "data", "location", "path"),
            expanded = red.json.null,
            kind = "file",
            segments = {
                {
                    text = util.get(item, "data", "location", "path")
                        .. ":"
                        .. util.get(item, "data", "location", "line") + 1
                        .. ":"
                        .. util.get(item, "data", "location", "column") + 1
                        .. ": "
                        .. item.detail,
                },
            },
            right_segments = red.array(),
        })
    end
    red.ui.create_panel(
        "project-search-results",
        { side = "right", width = 64, title = "Project Search Results" }
    )
    red.ui.update_panel("project-search-results", rows)
    red.state.panel_open = true
    if focus then
        red.ui.focus_panel("project-search-results")
    end
end

function M.restore_project_search_pane(_, event)
    for _, pane in ipairs(event.panels) do
        if pane.id == "project-search-results" and util.boolean(pane.visible) then
            red.storage.read("exported_panel", M.project_search_panel_loaded)
            return
        end
    end
end

red.on("editor:panes_restore", M.restore_project_search_pane)

function M.project_search_panel_loaded(event)
    local saved = event.value
    if not util.present(saved) then
        return
    end
    red.state.items = saved.items
    red.state.query = saved.query
    red.state.hidden = saved.hidden
    red.state.ignored = saved.ignored
    red.state.follow = saved.follow
    red.state.regex = saved.regex
    red.state.preview = saved.preview
    red.state.truncated = saved.truncated
    M.export_results_panel(false)
end

function M.export_panel_event(_, event)
    if event.action == "close" then
        red.ui.close_panel("project-search-results")
        red.state.panel_open = false
        return
    end
    if event.action ~= "activate" or not util.present(event.row) then
        return
    end
    for _, item in ipairs(red.state.items) do
        if item.id == event.row.id then
            red.editor.open_location(util.get(item, "data", "location"), "current")
            return
        end
    end
end

red.on("panel:event:project-search-results", M.export_panel_event)

function M.picker_cancelled(event)
    red.state.picker = nil
    M.cancel_search()
end

function M.close_search_picker()
    local handle = red.state.picker
    if not util.present(handle) then
        return
    end
    red.state.picker = nil
    red.ui.close_picker(handle)
end

function M.deactivate()
    M.close_search_picker()
    M.cancel_search()
    red.ui.close_panel("project-search-results")
end

red.lifecycle("deactivate", M.deactivate)

function M.before_exit(_, snapshot)
    if not red.state.panel_open then
        red.storage.set("exported_panel", red.json.null)
        return
    end
    red.storage.set("exported_panel", {
        items = red.state.items,
        query = red.state.query,
        hidden = red.state.hidden,
        ignored = red.state.ignored,
        follow = red.state.follow,
        regex = red.state.regex,
        preview = red.state.preview,
        truncated = red.state.truncated,
    })
end

red.lifecycle("before_exit", M.before_exit)

red.state = M.initial_state()
