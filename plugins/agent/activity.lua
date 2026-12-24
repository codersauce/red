local red = require("red")
local util = red.util
local M = require("controller")
require("changes")

function M.activity(_, event)
    if not M.is_current_session(event.session_id) then
        return
    end
    local update = event.update
    if type(update) ~= "table" then
        return
    end
    local activity = util.text(update.activity)
    if activity == "" then
        activity = util.kind(update)
    end
    if activity == "thought" or activity == "agent_thought_chunk" then
        M.thought_activity(update)
    elseif activity == "tool_call" or (activity == "tool" and update.phase == "started") then
        M.tool_activity(update)
    elseif activity == "tool" or activity == "tool_call_update" then
        M.update_tool_activity(update)
    elseif activity == "plan" then
        M.set_phase("working", "Planning…")
    end
end

red.on("agent:activity", M.activity)

function M.optional_text(value, fallback)
    if util.present(value) then
        local text = value
        return text
    end
    return fallback
end

function M.thought_activity(update)
    if util.present(update.content) then
        local content = update.content
        local text = content.text
        if text ~= "" then
            local thought = red.state.thought .. text
            if util.length(thought) > 240 then
                thought = util.slice(thought, util.length(thought) - 240)
            end
            red.state.thought = thought
            M.render_activity()
        end
    end
    M.set_phase("thinking", M.working_verb())
end

function M.tool_activity(update)
    local title = M.optional_text(update.title, "")
    if title == "" then
        title = M.optional_text(update.kind, "Tool")
    end
    M.update_tool_activity {
        tool_call_id = update.tool_call_id,
        title = title,
        full_title = update.full_title,
        status = M.optional_text(update.status, "in_progress"),
        kind = update.kind,
        detail = update.detail,
        picture = update.picture,
    }
end

function M.update_tool_activity(update)
    local target = M.optional_text(update.tool_call_id, "")
    local status = M.optional_text(update.status, "")
    local title = M.optional_text(update.title, "")
    local full_title = M.optional_text(update.full_title, title)
    local kind = M.optional_text(update.kind, "tool")
    local detail = M.optional_text(update.detail, "")
    local rows = red.state.activity_rows
    local updated = red.array()
    local active = ""
    local found = false
    for _, row in ipairs(rows) do
        local row = util.copy(row)
        if row.id == target and row.id ~= "" then
            found = true
            if status ~= "" then
                row.status = status
            end
            if title ~= "" then
                row.title = title
            end
            if full_title ~= "" then
                row.full_title = full_title
            end
            if detail ~= "" then
                row.detail = detail
            end
        end
        if row.status == "in_progress" or row.status == "pending" then
            active = row.title
        end
        table.insert(updated, row)
    end
    -- A completed item can arrive without its start, for example after reconnecting.
    if not found and title ~= "" and #updated < 100 then
        local row_status = status
        if row_status == "" then
            row_status = "in_progress"
        end
        table.insert(updated, {
            id = target,
            title = title,
            full_title = full_title,
            status = row_status,
            kind = kind,
            detail = detail,
        })
        if row_status == "in_progress" or row_status == "pending" then
            active = title
        end
    end
    red.state.activity_rows = updated
    if status == "completed" then
        M.show_picture(target, M.optional_text(update.picture, ""))
    end
    M.render_activity()
    if active ~= "" then
        M.set_phase("tool", active)
    elseif red.state.streaming then
        M.set_phase("streaming", "Writing…")
    else
        M.set_phase("working", "Working…")
    end
end

-- A picture that a tool opened or made gets a block of its own.
function M.show_picture(tool_call_id, picture)
    local id = "picture:" .. tool_call_id
    if picture == "" or tool_call_id == "" then
        return
    end
    local blocks = red.state.transcript_blocks
    for _, block in ipairs(blocks) do
        if block.id == id then
            return
        end
    end
    -- The step that opened it stays above.
    M.ensure_activity_block()
    blocks = red.state.transcript_blocks
    table.insert(blocks, { id = id, kind = "activity", format = "markdown", text = picture })
    red.state.transcript_blocks = blocks
    M.render_conversation()
end

function M.ensure_activity_block()
    local block_id = util.text(red.state.activity_block_id)
    if block_id ~= "" then
        return block_id
    end
    local generation = util.integer(red.state.block_generation) + 1
    red.state.block_generation = generation
    block_id = "activity:" .. generation
    red.state.activity_block_id = block_id
    local blocks = red.state.transcript_blocks
    table.insert(blocks, { id = block_id, kind = "activity", format = "plain", text = "" })
    red.state.transcript_blocks = blocks
    return block_id
end

function M.activity_glyph(status)
    if status == "completed" then
        return "✓"
    end
    if status == "failed" then
        return "✗"
    end
    if status == "cancelled" then
        return "−"
    end
    return "→"
end

function M.activity_details(rows)
    local text = ""
    for _, row in ipairs(rows) do
        if text ~= "" then
            text = text .. "\n"
        end
        text = text .. M.activity_glyph(row.status) .. " " .. row.full_title
        if row.detail ~= "" then
            text = text .. " · " .. row.detail
        end
    end
    return text
end

function M.add_activity_count(text, count, singular, plural)
    if count == 0 then
        return text
    end
    if text ~= "" then
        text = text .. " · "
    end
    if count == 1 then
        return text .. "1 " .. singular
    end
    return text .. count .. " " .. plural
end

function M.activity_summary(rows)
    local failed = 0
    local stopped = 0
    local retries = 0
    for _, row in ipairs(rows) do
        if row.retried then
            retries = retries + 1
        elseif row.status == "failed" then
            failed = failed + 1
        elseif row.status == "cancelled" then
            stopped = stopped + 1
        end
    end
    local text = M.add_activity_count("Activity", #rows, "action", "actions")
    text = M.add_activity_count(text, failed, "issue", "issues")
    text = M.add_activity_count(text, retries, "retry", "retries")
    text = M.add_activity_count(text, stopped, "stopped", "stopped")
    return text
end

function M.short_activity_row(row)
    local title = row.title
    if row.status == "completed" then
        if util.starts_with(title, "Reading ") then
            title = "Read " .. util.slice(title, 8)
        elseif util.starts_with(title, "Editing ") then
            title = "Edit request · " .. util.slice(title, 8)
        elseif util.starts_with(title, "Creating ") then
            title = "Create request · " .. util.slice(title, 9)
        elseif util.starts_with(title, "Searching for ") then
            title = "Searched for " .. util.slice(title, 14)
        elseif util.starts_with(title, "Checking language-server status for ") then
            title = "Checked language-server status for " .. util.slice(title, 36)
        elseif util.starts_with(title, "Checking diagnostics for ") then
            title = "Checked diagnostics for " .. util.slice(title, 25)
        elseif util.starts_with(title, "Checking rename support for ") then
            title = "Checked rename support for " .. util.slice(title, 28)
        elseif util.starts_with(title, "Previewing rename in ") then
            title = "Previewed rename in " .. util.slice(title, 21)
        elseif util.starts_with(title, "Applying language-server edits") then
            title = "Language-server edit request"
        end
    end
    if row.status == "failed" and not util.starts_with(title, "Exit ") then
        if util.starts_with(title, "Editing ") then
            title = "Failed edit · " .. util.slice(title, 8)
        end
        local reason = M.failed_activity_reason(row.detail)
        if reason ~= "failed" or row.kind ~= "edit" then
            title = title .. " — " .. reason
        end
        if row.retried then
            title = title .. " · retried"
        end
    end
    return "  " .. M.activity_glyph(row.status) .. " " .. title
end

function M.failed_activity_reason(detail)
    local detail = red.text.lower(detail)
    if #util.split(detail, "outside workspace") > 1 then
        return "outside workspace"
    end
    if #util.split(detail, "not found") > 1 then
        return "not found"
    end
    if
        #util.split(detail, "stale revision") > 1
        or #util.split(detail, "stale editor revision") > 1
        or #util.split(detail, "stale_revision") > 1
        or #util.split(detail, "file changed") > 1
        or #util.split(detail, "changed since") > 1
        or #util.split(detail, "revision mismatch") > 1
        or #util.split(detail, "revision changed") > 1
    then
        return "file changed; reread"
    end
    if
        #util.split(detail, "timed out") > 1
        or #util.split(detail, "timeout") > 1
        or #util.split(detail, "deadline exceeded") > 1
    then
        return "timed out; retry"
    end
    if
        #util.split(detail, "not ready") > 1
        or #util.split(detail, "still starting") > 1
        or #util.split(detail, "server is starting") > 1
    then
        return "not ready; retry"
    end
    if
        #util.split(detail, "invalid range") > 1
        or #util.split(detail, "line range") > 1
        or #util.split(detail, "out of bounds") > 1
        or #util.split(detail, "must be between") > 1
        or #util.split(detail, "must be >=") > 1
    then
        return "invalid range"
    end
    if
        #util.split(detail, "invalid argument") > 1
        or #util.split(detail, "invalid_argument") > 1
        or #util.split(detail, "invalid parameter") > 1
        or #util.split(detail, "invalid scope") > 1
    then
        return "invalid argument"
    end
    return "failed"
end

function M.activity_preview(rows)
    local text = ""
    local start = #rows - 5
    local index = 0
    for _, row in ipairs(rows) do
        if index >= start then
            if text ~= "" then
                text = text .. "\n"
            end
            text = text .. M.short_activity_row(row)
        end
        index = index + 1
    end
    return text .. "\n  View all details…"
end

function M.remember_activity(block_id, rows)
    local history = red.array()
    local current = { id = block_id, expanded = false }
    for _, entry in ipairs(red.state.activity_history) do
        if entry.id == block_id then
            current = entry
        else
            table.insert(history, entry)
        end
    end
    if #history >= 100 then
        local bounded = red.array()
        local index = 0
        for _, entry in ipairs(history) do
            if index > 0 then
                table.insert(bounded, entry)
            end
            index = index + 1
        end
        history = bounded
    end
    current.details = M.activity_details(rows)
    current.rows = rows
    table.insert(history, current)
    red.state.activity_history = history
end

function M.render_activity()
    local rows = red.state.activity_rows
    if #rows == 0 then
        return
    end
    local block_id = M.ensure_activity_block()
    local text = "▸ " .. M.activity_summary(rows)
    M.remember_activity(block_id, rows)
    local blocks = red.state.transcript_blocks
    local updated = red.array()
    for _, block in ipairs(blocks) do
        local block = util.copy(block)
        if block.id == block_id then
            block.text = text
        end
        table.insert(updated, block)
    end
    red.state.transcript_blocks = updated
    M.render_conversation()
end

function M.collapse_activity(elapsed_ms, turn_id)
    local block_id = util.text(red.state.activity_block_id)
    local blocks = red.state.transcript_blocks
    local previous_visible = M.flat_transcript(blocks)
    red.state.activity_block_id = ""
    local rows = red.array()
    for _, row in ipairs(red.state.activity_rows) do
        local row = util.copy(row)
        if row.status == "in_progress" or row.status == "pending" then
            row.status = "cancelled"
        end
        table.insert(rows, row)
    end
    red.state.activity_rows = red.array()
    red.state.thought = ""
    local elapsed = M.format_turn_elapsed(elapsed_ms)
    local count = #rows
    local recorded = util.text(turn_id) ~= ""
    if block_id == "" and count == 0 and elapsed == "" and not recorded then
        return
    end
    local updated = red.array()
    for _, block in ipairs(blocks) do
        if block_id == "" or block.id ~= block_id then
            table.insert(updated, block)
        end
    end
    if count > 0 or block_id ~= "" or recorded then
        local summary_id = block_id
        if summary_id == "" then
            local generation = util.integer(red.state.block_generation) + 1
            red.state.block_generation = generation
            summary_id = "activity:" .. generation
        end
        M.remember_activity(summary_id, rows)
        local history = red.state.activity_history
        local files = history[#history].changes or {}
        local summary = count > 0 and ("▸ " .. M.activity_summary(rows)) or ""
        if recorded and #files == 0 then
            if summary ~= "" then
                summary = summary .. "\n"
            end
            summary = summary .. "Changes · 0 files in Red"
        end
        updated = M.place_activity_summary(blocks, block_id, {
            id = summary_id,
            kind = "activity",
            format = "plain",
            text = summary,
        })
    end
    if elapsed ~= "" then
        local generation = util.integer(red.state.block_generation) + 1
        red.state.block_generation = generation
        -- No history entry: expanding tool activity must not expand the timer.
        table.insert(updated, {
            id = "activity:" .. generation,
            kind = "activity",
            format = "plain",
            text = "Worked for " .. elapsed,
        })
    end
    red.state.transcript =
        M.replace_visible_transcript(previous_visible, M.flat_transcript(updated))
    red.state.transcript_blocks = updated
    M.render_conversation()
    red.storage.set("transcript", red.state.transcript)
end

function M.place_activity_summary(blocks, block_id, summary_block)
    local anchor = block_id
    local activity_index = -1
    local answer_index = -1
    local answer_id = ""
    local index = 0
    for _, block in ipairs(blocks) do
        if block.kind == "user" then
            answer_index = -1
            answer_id = ""
        end
        if block.kind == "agent" then
            answer_index = index
            answer_id = block.id
        end
        if block.id == block_id and block_id ~= "" then
            activity_index = index
        end
        index = index + 1
    end
    if answer_index >= 0 and (activity_index < 0 or activity_index > answer_index) then
        anchor = answer_id
    end
    local updated = red.array()
    local inserted = false
    for _, block in ipairs(blocks) do
        if not inserted and anchor ~= "" and block.id == anchor then
            table.insert(updated, summary_block)
            inserted = true
        end
        if block_id == "" or block.id ~= block_id then
            table.insert(updated, block)
        end
    end
    if not inserted then
        table.insert(updated, summary_block)
    end
    return updated
end

function M.format_turn_elapsed(elapsed_ms)
    local ms = util.integer(elapsed_ms)
    if ms <= 0 then
        return ""
    end
    local seconds = ms // 1000
    if seconds < 1 then
        return "<1s"
    end
    if seconds < 60 then
        return seconds .. "s"
    end
    local minutes = seconds // 60
    local remaining_seconds = seconds - minutes * 60
    if minutes < 60 then
        return minutes .. "m " .. remaining_seconds .. "s"
    end
    local hours = minutes // 60
    local remaining_minutes = minutes - hours * 60
    return hours .. "h " .. remaining_minutes .. "m " .. remaining_seconds .. "s"
end

function M.panel_event(_, event)
    if event.action == "filter_input" and red.state.session_browser_open then
        M.session_browser_query_changed(util.text(event.text))
    elseif event.action == "filter_submit" and red.state.session_browser_open then
        local query = util.text(event.text)
        M.session_browser_query_changed(query)
        if
            query == red.state.session_browser_results_query
            and #red.state.session_browser_results > 0
        then
            M.session_selected(red.state.session_browser_results[1])
        end
    elseif event.action == "filter_cancel" and red.state.session_browser_open then
        M.close_session_browser()
    elseif event.action == "submit" then
        local text = util.text(event.text)
        if red.text.trim(text) ~= "" then
            M.prompt_submitted(text)
        end
    elseif event.action == "composer_focus" then
        red.ui.focus_text_panel_composer("agent-conversation")
    elseif event.action == "interrupt" then
        M.cancel()
    elseif event.action == "model" then
        M.choose_model()
    elseif event.action == "context_tab" then
        M.select_session_scope(util.text(event.text))
    elseif event.action == "session_preview" and red.state.session_browser_open then
        -- Peek at the row the host shows as selected.
        M.session_browser_selection_changed(util.text(event.text))
        M.toggle_session_preview()
    elseif (event.action == "up" or event.action == "down") and red.state.session_browser_open then
        M.session_browser_selection_changed(event.text)
    elseif event.action == "sessions" then
        M.choose_session()
    elseif event.action == "activity" then
        M.toggle_activity()
    elseif
        event.action == "activate_block" and util.starts_with(event.text, "interruption-choice:")
    then
        local choice = util.slice(event.text, util.length("interruption-choice:"))
        if choice ~= "hint" then
            M.resolve_interruption(choice)
        end
    elseif event.action == "activate_block" then
        if red.state.session_browser_open then
            M.activate_session_browser_block(event.text)
        elseif util.starts_with(event.text, "change:") then
            M.open_change(event.text)
        else
            M.activate_activity_block(event.text)
        end
    elseif event.action == "clear" then
        M.clear_conversation()
    elseif event.action == "new" then
        M.new_conversation()
    elseif event.action == "history" then
        M.history()
    elseif event.action == "close" then
        M.close_conversation()
    elseif event.action == "view" then
        -- A compact pane on a narrow terminal steps aside while the editor has
        -- focus; it is still open, so completion notices must say where it went.
        red.state.panel_in_view = util.text(event.text, "visible") ~= "hidden"
    end
end

red.on("panel:event:agent-conversation", M.panel_event)

function M.toggle_activity()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    local history = red.state.activity_history
    for index = #history, 1, -1 do
        if #history[index].rows > 0 then
            M.activate_activity_block(history[index].id)
            return
        end
    end
    M.render_conversation()
end

red.command {
    name = "AgentActivity",
    title = "Toggle agent activity details",
    category = "Agent",
    description = "Expand or collapse tool activity in the conversation",
    scope = "global",
    run = M.toggle_activity,
}

function M.activate_activity_block(block_id)
    local history = red.array()
    for _, entry in ipairs(red.state.activity_history) do
        local entry = util.copy(entry)
        if block_id == "activity-details:" .. entry.id then
            M.open_activity_details(entry.id)
            return
        end
        if entry.id == block_id then
            entry.expanded = not entry.expanded
        end
        table.insert(history, entry)
    end
    red.state.activity_history = history
    M.render_conversation()
end

function M.activity_row_detail(row)
    local detail = {
        { { text = row.full_title, style = M.heading_style() } },
        { { text = row.status, style = M.muted_style() } },
    }
    if row.detail ~= "" then
        table.insert(detail, { { text = row.detail, style = M.normal_style() } })
    end
    return detail
end

function M.open_activity_details(block_id)
    red.state.activity_inspector_id = block_id
    for _, entry in ipairs(red.state.activity_history) do
        if entry.id == block_id and #entry.rows > 0 then
            red.state.activity_inspector_detail = M.activity_row_detail(entry.rows[1])
        end
    end
    red.ui.open_workspace(
        "agent-activity",
        { title = "Agent activity", detail_ratio = 58, min_two_pane_width = 88 }
    )
    M.render_activity_inspector()
end

function M.render_activity_inspector()
    local rows = red.array()
    for _, entry in ipairs(red.state.activity_history) do
        if entry.id == red.state.activity_inspector_id then
            local index = 0
            for _, row in ipairs(entry.rows) do
                table.insert(rows, {
                    id = "tool:" .. index,
                    selectable = true,
                    segments = { { text = M.short_activity_row(row), style = M.normal_style() } },
                    data = row,
                })
                index = index + 1
            end
        end
    end
    red.ui.update_workspace(
        "agent-activity",
        { rows = rows, detail = red.state.activity_inspector_detail }
    )
end

function M.activity_inspector_event(_, event)
    if event.action == "q" or event.action == "escape" then
        red.ui.close_workspace("agent-activity")
        red.state.activity_inspector_id = ""
        return
    end
    if util.present(event.row) and util.present(event.row.data) then
        red.state.activity_inspector_detail = M.activity_row_detail(event.row.data)
        M.render_activity_inspector()
    end
end

red.on("workspace:event:agent-activity", M.activity_inspector_event)

function M.clear_conversation()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    M.reset_stream_render()
    red.state.transcript_blocks = red.array()
    red.state.activity_block_id = ""
    red.state.activity_rows = red.array()
    red.state.activity_history = red.array()
    red.state.thought = ""
    -- Queued messages still run after a Clear, so they stay visible.
    red.ui.update_text_panel("agent-conversation", M.with_unsent_prompts(red.array()))
    red.ui.set_text_panel_composer_state(
        "agent-conversation",
        true,
        "Conversation view cleared · context preserved"
    )
end

red.command {
    name = "AgentClear",
    title = "Clear agent conversation",
    category = "Agent",
    description = "Clear the visible conversation while preserving context",
    aliases = { "clear chat" },
    scope = "global",
    run = M.clear_conversation,
}

function M.reset_stream_render()
    local timer = util.text(red.state.stream_timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
        red.state.stream_timer = ""
    end
    red.state.streaming = false
    red.state.stream_block_id = ""
    red.state.stream_delta = ""
    red.state.stream_trimmed = false
end

function M.close_conversation()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    if red.state.panel_open then
        red.ui.set_panel_visible("agent-conversation", false)
        red.state.panel_open = false
    end
    red.ui.focus_editor()
end

red.command {
    name = "AgentClose",
    title = "Close agent conversation",
    category = "Agent",
    description = "Hide the conversation pane without ending the session",
    aliases = { "hide chat" },
    scope = "global",
    run = M.close_conversation,
}

function M.new_conversation()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    if red.state.session_switch_target ~= "" then
        red.ui.message("Wait for the selected Agent session to finish restoring")
        return
    end
    M.resolve_agent_issue()
    M.reset_model_state()
    red.state.resume_hint = ""
    red.state.resume_age = ""
    red.state.interruption_id = ""
    -- The saved thread is about to be forgotten; opening the pane must not
    -- resume it first.
    local pane = red.state.pane
    pane.resume_pending = false
    red.state.pane = pane
    M.set_phase("idle", "")
    M.clear_conversation()
    red.state.transcript = ""
    red.storage.set("transcript", "")
    red.ui.clear_text_panel_composer("agent-conversation")
    M.open_conversation()
    M.render_conversation()
    red.ui.set_text_panel_composer_state("agent-conversation", true, "")
    M.load_default_model()
    -- The core forgets the old thread and starts the next one right away.
    red.agent.reset(true)
end

red.command {
    name = "AgentStart",
    title = "Start agent session",
    category = "Agent",
    description = "Start a new agent conversation",
    aliases = { "new chat" },
    scope = "global",
    run = M.new_conversation,
}
red.command {
    name = "AgentNew",
    title = "Start new agent conversation",
    category = "Agent",
    description = "Reset the session and start a new conversation",
    aliases = { "new conversation" },
    scope = "global",
    run = M.new_conversation,
}

function M.prompt_cancelled(event) end

return M
