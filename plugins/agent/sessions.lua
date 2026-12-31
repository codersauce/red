local red = require("red")
local util = red.util
local M = require("controller")

function M.choose_session()
    if M.pane_phase() ~= "idle" then
        red.ui.message("Wait for the current agent operation to finish")
        return
    end
    if M.queued_count() > 0 or red.state.interruption_id ~= "" then
        red.ui.message("Send, discard, or resolve held Agent follow-ups before switching sessions")
        return
    end
    if red.state.session_browser_open then
        M.close_session_browser()
        return
    end
    M.ensure_conversation_panel()
    red.state.session_browser_open = true
    red.state.session_browser_cwd = ""
    red.state.session_browser_request = -1
    red.state.session_browser_reset_selection = false
    red.state.session_browser_results = red.array()
    red.state.session_browser_results_query = ""
    red.config.read("cwd", M.session_browser_cwd_loaded)
end

red.command {
    name = "AgentSessions",
    title = "Resume agent session",
    category = "Agent",
    description = "Search and resume a previous conversation in the Agent pane",
    aliases = { "resume session", "switch session", "previous agent session" },
    scope = "global",
    run = M.choose_session,
}

function M.session_browser_cwd_loaded(result)
    if not red.state.session_browser_open then
        return
    end
    local cwd = util.text(result.value, ".")
    local previous = red.state.session_browser_views[cwd]
    local scope = "red"
    local query = ""
    local selected = ""
    local selected_index = 0
    local preview = false
    if util.present(previous) then
        scope = util.text(previous.scope, "red")
        query = util.text(previous.query)
        selected = util.text(previous.selected)
        selected_index = util.integer(previous.selected_index)
        preview = util.boolean(previous.preview)
    end
    local scopes = M.session_scopes()
    if not util.contains(scopes, scope) then
        scope = scopes[1]
    end
    red.state.session_browser_cwd = cwd
    red.state.session_browser_scope = scope
    red.state.session_browser_query = query
    red.state.session_browser_selected = selected
    red.state.session_browser_selected_index = selected_index
    red.state.session_browser_preview_open = preview
    red.state.session_browser_preview_request = -1
    red.state.session_browser_preview_debounce = ""
    red.ui.enter_text_panel_context("agent-conversation", "Search previous sessions…", {
        key = cwd,
        query = query,
        tab = scope,
        tab_shortcut = "Alt-s",
        tabs = M.session_tabs(),
    })
    M.refresh_session_browser_header()
    M.render_session_browser(red.array(), "", true, false, false)
    if preview then
        red.ui.set_text_panel_preview(
            "agent-conversation",
            { session_id = selected, loading = true }
        )
    end
    M.request_sessions(false)
end

-- The core says which lists the agent has.
function M.session_scopes()
    local scopes = red.state.pane.session_scopes
    if not util.present(scopes) or #scopes == 0 then
        return { "red" }
    end
    return scopes
end

function M.session_scope_label(scope)
    if scope == "workspace" then
        return "This workspace"
    end
    if scope == "all" then
        return "All " .. M.backend_name()
    end
    return "Red"
end

function M.session_tabs()
    local compact = { red = "Red", workspace = "Here", all = "All" }
    local scopes = M.session_scopes()
    local tabs = red.array()
    for _, scope in ipairs(scopes) do
        local label = M.session_scope_label(scope)
        -- A single tab is a title, so it also names the agent.
        if #scopes == 1 then
            label = M.backend_name() .. " · " .. (scope == "red" and "Red sessions" or label)
        end
        table.insert(tabs, { id = scope, label = label, compact_label = compact[scope] })
    end
    return tabs
end

function M.refresh_session_browser_header()
    if not red.state.session_browser_open then
        return
    end
    -- The scope is shown, and changed, by the picker's tabs.
    red.ui.set_text_panel_header_detail("agent-conversation", { text = "Previous sessions" })
end

function M.request_sessions(contents)
    if not red.state.session_browser_open then
        return
    end
    local label = "Searching " .. M.session_scope_label(red.state.session_browser_scope) .. " sessions…"
    if contents then
        label = "Searching conversation text…"
    end
    red.ui.set_text_panel_status(
        "agent-conversation",
        { busy = true, label = label, stream = false }
    )
    local request = red.agent.list_sessions(
        red.state.session_browser_cwd,
        red.state.session_browser_scope,
        red.state.session_browser_query,
        red.state.session_id,
        contents,
        M.sessions_loaded
    )
    red.state.session_browser_request = request
    red.state.session_browser_searching_contents = contents
end

function M.sessions_loaded(result, request_id)
    if request_id ~= red.state.session_browser_request then
        return
    end
    local searched_contents = red.state.session_browser_searching_contents
    red.state.session_browser_request = -1
    red.state.session_browser_searching_contents = false
    if not red.state.session_browser_open then
        return
    end
    red.ui.set_text_panel_status("agent-conversation")
    if red.state.session_browser_reset_selection then
        -- An empty update moves the host's selection back to the first row.
        red.state.session_browser_reset_selection = false
        red.state.session_browser_selected = ""
        red.state.session_browser_selected_index = 0
        red.ui.update_text_panel("agent-conversation", red.array())
    end
    local error = util.text(result.error)
    if error ~= "" then
        red.state.session_browser_results = red.array()
        red.state.session_browser_results_query = red.state.session_browser_query
        M.render_session_browser(
            red.array(),
            "Could not load sessions: " .. error,
            false,
            false,
            false
        )
        return
    end
    red.state.session_browser_results = result.sessions
    red.state.session_browser_results_query = red.state.session_browser_query
    local search_contents = not searched_contents
        and red.text.trim(red.state.session_browser_query) ~= ""
    M.restore_session_browser_selection(result.sessions)
    M.render_session_browser(result.sessions, "", false, util.boolean(result.more), search_contents)
    if red.state.session_browser_preview_open then
        M.queue_session_preview()
    end
    if search_contents then
        M.request_sessions(true)
    end
end

function M.restore_session_browser_selection(sessions)
    local selected = util.text(red.state.session_browser_selected)
    local selected_index = util.integer(red.state.session_browser_selected_index)
    local index = 0
    local found = false
    for _, session in ipairs(sessions) do
        if util.text(session.id) == selected then
            selected_index = index
            found = true
        end
        index = index + 1
    end
    if not found and #sessions > 0 then
        -- Matches the host, which keeps the row position of a selection that went away.
        if selected_index >= #sessions then
            selected_index = #sessions - 1
        end
        if selected_index < 0 then
            selected_index = 0
        end
        selected = util.text(sessions[selected_index + 1].id)
    end
    if #sessions == 0 then
        selected = ""
        selected_index = 0
    end
    red.state.session_browser_selected = selected
    red.state.session_browser_selected_index = selected_index
end

function M.render_session_browser(sessions, error, loading, more, searching)
    if not red.state.session_browser_open then
        return
    end
    local blocks = red.array()
    if loading then
        table.insert(blocks, {
            id = "session-browser:loading",
            kind = "text",
            format = "plain",
            text = "Loading sessions…",
        })
    end
    if error ~= "" then
        table.insert(
            blocks,
            { id = "session-browser:error", kind = "error", format = "plain", text = error }
        )
    end
    local current_group = ""
    for _, session in ipairs(sessions) do
        local group = util.text(session.time_group, "Earlier")
        if group ~= current_group then
            table.insert(blocks, {
                id = "session-browser:group:" .. group,
                kind = "text",
                format = "plain",
                text = group,
            })
            current_group = group
        end
        local detail = util.text(session.detail)
        local snippet = util.text(session.snippet)
        if not util.boolean(session.resumable) then
            -- Elsewhere, even a Red session continues in a new thread here.
            if util.boolean(session.is_red) then
                detail = detail .. " · Continue here"
            else
                detail = detail .. " · Continue in Red"
            end
        end
        if snippet ~= "" then
            detail = detail .. " · " .. snippet
        end
        table.insert(blocks, {
            id = "session-browser:session:" .. util.text(session.id),
            kind = "action",
            format = "plain",
            text = util.text(session.label, "Untitled session") .. "\n" .. detail,
        })
    end
    if more then
        local text = "Showing the " .. #sessions .. " most recent · type to search older sessions"
        if red.text.trim(red.state.session_browser_query) ~= "" then
            text = "Showing the " .. #sessions .. " most recent matches"
        end
        table.insert(
            blocks,
            { id = "session-browser:more", kind = "text", format = "plain", text = text }
        )
    end
    if not loading and error == "" and #sessions == 0 then
        local message = "No previous sessions in this scope"
        if searching then
            message = "No matching titles · searching conversation text…"
        elseif red.text.trim(red.state.session_browser_query) ~= "" then
            message = "No matching sessions"
        end
        table.insert(
            blocks,
            { id = "session-browser:empty", kind = "text", format = "plain", text = message }
        )
    end
    red.ui.update_text_panel("agent-conversation", blocks)
end

function M.session_browser_query_changed(query)
    if not red.state.session_browser_open or query == red.state.session_browser_query then
        return
    end
    red.state.session_browser_query = query
    red.state.session_browser_request = -1
    red.state.session_browser_reset_selection = true
    local previous = util.text(red.state.session_browser_debounce)
    if previous ~= "" then
        red.time.cancel_timeout(previous)
    end
    local timer = red.time.set_timeout(150)
    red.state.session_browser_debounce = timer
end

function M.session_browser_timeout(_, event)
    if event.timer_id == red.state.session_browser_preview_debounce then
        red.state.session_browser_preview_debounce = ""
        M.request_session_preview()
        return
    end
    if event.timer_id ~= red.state.session_browser_debounce then
        return
    end
    red.state.session_browser_debounce = ""
    M.request_sessions(false)
end

red.on("timeout:callback", M.session_browser_timeout)

function M.session_browser_selection_changed(block_id)
    if not red.state.session_browser_open then
        return
    end
    local index = 0
    for _, session in ipairs(red.state.session_browser_results) do
        local id = util.text(session.id)
        if block_id == "session-browser:session:" .. id then
            if id == red.state.session_browser_selected then
                return
            end
            red.state.session_browser_selected = id
            red.state.session_browser_selected_index = index
            red.state.session_browser_preview_request = -1
            if red.state.session_browser_preview_open then
                M.queue_session_preview()
            end
            return
        end
        index = index + 1
    end
end

function M.toggle_session_preview()
    if not red.state.session_browser_open then
        return
    end
    local open = not red.state.session_browser_preview_open
    local previous = util.text(red.state.session_browser_preview_debounce)
    if previous ~= "" then
        red.time.cancel_timeout(previous)
    end
    red.state.session_browser_preview_open = open
    red.state.session_browser_preview_request = -1
    red.state.session_browser_preview_debounce = ""
    if not open then
        red.ui.set_text_panel_preview("agent-conversation")
        return
    end
    M.queue_session_preview()
end

function M.queue_session_preview()
    if not red.state.session_browser_open or not red.state.session_browser_preview_open then
        return
    end
    local selected = util.text(red.state.session_browser_selected)
    if selected == "" then
        red.ui.set_text_panel_preview(
            "agent-conversation",
            { error = "Select a session to preview" }
        )
        return
    end
    local item = red.json.null
    for _, session in ipairs(red.state.session_browser_results) do
        if util.text(session.id) == selected then
            item = session
        end
    end
    if not util.present(item) then
        return
    end
    local cached = red.state.session_browser_preview_cache[selected]
    if util.present(cached) then
        if cached.updated_at == item.updated_at then
            red.ui.set_text_panel_preview("agent-conversation", {
                session_id = selected,
                prompt = util.text(cached.prompt),
                response = util.text(cached.response),
            })
            return
        end
    end
    local previous = util.text(red.state.session_browser_preview_debounce)
    if previous ~= "" then
        red.time.cancel_timeout(previous)
    end
    red.ui.set_text_panel_preview("agent-conversation", { session_id = selected, loading = true })
    local timer = red.time.set_timeout(120)
    red.state.session_browser_preview_debounce = timer
end

function M.request_session_preview()
    if not red.state.session_browser_open or not red.state.session_browser_preview_open then
        return
    end
    local selected = util.text(red.state.session_browser_selected)
    if selected == "" then
        return
    end
    local request = red.agent.read_session_preview(
        red.state.session_browser_cwd,
        selected,
        M.session_preview_loaded
    )
    red.state.session_browser_preview_request = request
end

function M.session_preview_loaded(result, request_id)
    if request_id ~= red.state.session_browser_preview_request then
        return
    end
    red.state.session_browser_preview_request = -1
    if not red.state.session_browser_open or not red.state.session_browser_preview_open then
        return
    end
    local error = util.text(result.error)
    if error ~= "" then
        red.ui.set_text_panel_preview("agent-conversation", { error = error })
        return
    end
    local id = util.text(result.session_id)
    if id == "" or id ~= red.state.session_browser_selected then
        return
    end
    local item = red.json.null
    for _, session in ipairs(red.state.session_browser_results) do
        if util.text(session.id) == id then
            item = session
        end
    end
    if not util.present(item) then
        return
    end
    local prompt = util.text(result.prompt)
    local response = util.text(result.response)
    local cache = red.state.session_browser_preview_cache
    cache[id] = { updated_at = item.updated_at, prompt = prompt, response = response }
    red.state.session_browser_preview_cache = cache
    red.ui.set_text_panel_preview(
        "agent-conversation",
        { session_id = id, prompt = prompt, response = response }
    )
end

function M.select_session_scope(scope)
    if not red.state.session_browser_open or not util.contains(M.session_scopes(), scope) then
        return
    end
    if scope == red.state.session_browser_scope then
        return
    end
    red.state.session_browser_scope = scope
    red.state.session_browser_results = red.array()
    red.state.session_browser_results_query = ""
    red.state.session_browser_reset_selection = true
    M.refresh_session_browser_header()
    M.render_session_browser(red.array(), "", true, false, false)
    M.request_sessions(false)
end

function M.close_session_browser()
    if not red.state.session_browser_open then
        return
    end
    local debounce = util.text(red.state.session_browser_debounce)
    if debounce ~= "" then
        red.time.cancel_timeout(debounce)
    end
    local cwd = util.text(red.state.session_browser_cwd)
    if cwd ~= "" then
        local views = red.state.session_browser_views
        views[cwd] = {
            scope = red.state.session_browser_scope,
            query = red.state.session_browser_query,
            selected = red.state.session_browser_selected,
            selected_index = red.state.session_browser_selected_index,
            preview = red.state.session_browser_preview_open,
        }
        red.state.session_browser_views = views
    end
    local preview_timer = util.text(red.state.session_browser_preview_debounce)
    if preview_timer ~= "" then
        red.time.cancel_timeout(preview_timer)
    end
    red.state.session_browser_open = false
    red.state.session_browser_request = -1
    red.state.session_browser_searching_contents = false
    red.state.session_browser_reset_selection = false
    red.state.session_browser_debounce = ""
    red.state.session_browser_results = red.array()
    red.state.session_browser_results_query = ""
    red.state.session_browser_preview_open = false
    red.state.session_browser_preview_request = -1
    red.state.session_browser_preview_debounce = ""
    red.ui.set_text_panel_status("agent-conversation")
    red.ui.exit_text_panel_context("agent-conversation")
    red.state.model_header_text = ""
    red.state.model_header_secondary = ""
    M.refresh_model_header()
end

function M.activate_session_browser_block(block_id)
    if block_id == "session-browser:back" then
        M.close_session_browser()
        return
    end
    for _, session in ipairs(red.state.session_browser_results) do
        if block_id == "session-browser:session:" .. util.text(session.id) then
            M.session_selected(session)
            return
        end
    end
end

function M.session_selected(item)
    if red.state.session_browser_query ~= red.state.session_browser_results_query then
        return
    end
    if M.pane_phase() ~= "idle" then
        red.ui.message("The Agent state changed; choose the session again")
        return
    end
    local target = util.text(item.id)
    if target == "" then
        return
    end
    local selected_index = 0
    local index = 0
    for _, session in ipairs(red.state.session_browser_results) do
        if util.text(session.id) == target then
            selected_index = index
        end
        index = index + 1
    end
    red.state.session_browser_selected = target
    red.state.session_browser_selected_index = selected_index
    local resume = util.boolean(item.resumable)
    local cwd = red.state.session_browser_cwd
    M.close_session_browser()
    red.state.session_switch_target = target
    local label = "Continuing in Red…"
    if resume then
        label = "Resuming session…"
    end
    M.set_phase("restoring", label)
    red.ui.set_text_panel_composer_state("agent-conversation", false, label)
    red.agent.switch_session(cwd, target, resume)
end

return M
