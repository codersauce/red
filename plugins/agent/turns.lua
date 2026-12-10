local red = require("red")
local util = red.util
local M = require("controller")

function M.cancel()
    red.agent.stop()
end

red.command {
    name = "AgentCancel",
    title = "Cancel agent request",
    category = "Agent",
    description = "Cancel the active agent request",
    aliases = { "stop agent" },
    scope = "global",
    run = M.cancel,
}

function M.update(event)
    if not M.is_current_session(event.session_id) then
        return
    end
    local delta = util.text(event.text)
    if delta == "" then
        return
    end
    local transcript = red.state.transcript
    local block_id = util.text(red.state.stream_block_id)
    if not red.state.streaming then
        if transcript ~= "" and not util.ends_with(transcript, "\n") then
            transcript = transcript .. "\n"
        end
        transcript = transcript .. "Agent: "
        local generation = util.integer(red.state.block_generation) + 1
        block_id = "agent:" .. generation
        red.state.block_generation = generation
        red.state.streaming = true
        red.state.stream_block_id = block_id
        local blocks = red.state.transcript_blocks
        table.insert(blocks, { id = block_id, kind = "agent", format = "markdown", text = "" })
        red.state.transcript_blocks = blocks
        M.render_conversation()
        M.set_phase("streaming", "Writing…")
    end
    transcript = transcript .. delta
    red.state.transcript = transcript
    local blocks = red.state.transcript_blocks
    local updated = red.array()
    for _, block in ipairs(blocks) do
        local block = util.copy(block)
        if block.id == block_id then
            block.text = util.text(block.text) .. delta
        end
        table.insert(updated, block)
    end
    red.state.transcript_blocks = updated
    red.state.stream_delta = util.text(red.state.stream_delta) .. delta
    local timer = util.text(red.state.stream_timer)
    if timer == "" then
        red.state.stream_timer = red.time.set_timeout(50)
    end
end

red.on("agent:update", function(_, event)
    return M.update(event)
end)

function M.message_completed(_, event)
    if not M.is_current_session(event.session_id) then
        return
    end
    local text = util.text(event.text)
    if not red.state.streaming then
        M.update(event)
    end
    local block_id = util.text(red.state.stream_block_id)
    local blocks = red.state.transcript_blocks
    local previous_visible = M.flat_transcript(blocks)
    local updated = red.array()
    for _, block in ipairs(blocks) do
        local block = util.copy(block)
        if block.id == block_id then
            block.text = text
        end
        table.insert(updated, block)
    end
    red.state.transcript_blocks = updated
    red.state.transcript =
        M.replace_visible_transcript(previous_visible, M.flat_transcript(updated))
    red.state.stream_delta = ""
    red.state.stream_trimmed = false
    M.render_conversation()
    M.finish_agent_message()
    M.set_phase("working", "Working…")
end

red.on("agent:message_completed", M.message_completed)

function M.replace_visible_transcript(previous, updated)
    local transcript = red.state.transcript
    if transcript ~= "" and not util.ends_with(transcript, "\n") then
        transcript = transcript .. "\n"
    end
    if previous == "" then
        return transcript .. updated
    end
    if util.ends_with(transcript, previous) then
        return util.slice(transcript, 0, util.length(transcript) - util.length(previous)) .. updated
    end
    return updated
end

function M.flat_transcript(blocks)
    local transcript = ""
    for _, block in ipairs(blocks) do
        -- Live progress is presentation-only; completion saves the summary and footer.
        if block.id ~= "" and block.id == red.state.activity_block_id then
            goto continue_1
        end
        -- Interruption choices and the resume divider are not conversation.
        if util.starts_with(block.id, "interruption-choice:") or block.id == "resume-notice" then
            goto continue_1
        end
        local text = util.text(block.text)
        if text == "" then
            goto continue_1
        end
        local label = "System"
        if block.kind == "user" then
            label = "You"
        elseif block.kind == "agent" then
            label = "Agent"
        elseif block.kind == "error" then
            label = "Error"
        elseif block.kind == "activity" then
            label = "Activity"
        end
        transcript = transcript .. label .. ": " .. text .. "\n"
        ::continue_1::
    end
    return transcript
end

function M.completed(_, event)
    if not M.is_current_session(event.session_id) or M.is_stale_turn(event.turn_id) then
        return
    end
    M.resolve_agent_issue()
    local stop_reason = util.text(event.stop_reason, "end_turn")
    if stop_reason == "end_turn" or stop_reason == "completed" then
        M.finish_agent_turn()
    end
    M.collapse_activity(event.elapsed_ms, event.turn_id)
    M.set_phase("idle", "")
    if stop_reason == "end_turn" or stop_reason == "completed" then
        if not red.state.panel_open or not red.state.panel_in_view then
            red.ui.message("Agent finished · Space A to view")
        end
        return
    end
    if stop_reason == "interrupted" or stop_reason == "cancelled" then
        M.append_transcript("System", "Stopped at your request.")
        red.ui.message("Agent stopped")
        return
    end
    M.append_transcript("System", "Agent stopped: " .. stop_reason)
    red.ui.message("Agent stopped: " .. stop_reason)
end

red.on("agent:completed", M.completed)

function M.send_queued()
    if M.queued_count() == 0 then
        red.ui.message("Nothing is queued")
        return
    end
    red.agent.send_queued(util.text(red.state.transcript))
end

red.command {
    name = "AgentSendQueued",
    title = "Send queued agent follow-ups",
    category = "Agent",
    description = "Resume follow-ups held after a stopped or failed turn",
    aliases = { "resume agent queue" },
    scope = "global",
    run = M.send_queued,
}

function M.discard_queued()
    M.resolve_agent_issue()
    local count = M.queued_count()
    red.agent.discard_queued()
    if count == 1 then
        red.ui.message("Dropped 1 queued follow-up")
    else
        red.ui.message("Dropped " .. count .. " queued follow-ups")
    end
end

red.command {
    name = "AgentDiscardQueued",
    title = "Discard queued agent follow-ups",
    category = "Agent",
    description = "Drop follow-ups that have not been sent to the agent",
    aliases = { "clear agent queue" },
    scope = "global",
    run = M.discard_queued,
}

function M.cancelled(_, event)
    if not M.is_current_session(event.session_id) then
        return
    end
    red.ui.message("Stopping the agent…")
end

red.on("agent:cancelled", M.cancelled)

function M.cancel_failed(_, event)
    if not M.is_current_session(util.text(event.session_id)) then
        return
    end
    M.report_agent_issue(
        "Could not stop the agent: " .. event.message .. " · press Ctrl-C to try again"
    )
end

red.on("agent:cancel_failed", M.cancel_failed)

function M.failed(event)
    if not M.is_current_session(util.text(event.session_id)) or M.is_stale_turn(event.turn_id) then
        return
    end
    if util.text(event.session_id) == "" and M.turn_running() then
        red.ui.message("Agent setup failed while a turn is active: " .. event.message)
        return
    end
    M.ensure_conversation_panel()
    M.collapse_activity(red.json.null, event.turn_id)
    M.set_phase("idle", "")
    M.append_transcript("Error", event.message)
    if util.text(red.state.session_id) == "" then
        -- The core kept any unsent message queued and paused; retry resumes it.
        local has_pending_prompt = M.queued_count() > 0
        local notice = M.backend_name() .. " unavailable: " .. event.message
        if has_pending_prompt then
            notice = notice .. ". Your prompt is preserved"
        end
        M.report_agent_issue(notice)
        local retry_label = "Retry " .. M.backend_name() .. " startup"
        if has_pending_prompt then
            retry_label = "Retry the saved prompt"
        end
        red.ui.open_picker("Retry " .. M.backend_name(), {
            { id = "retry", label = retry_label, kind = "Action" },
            { id = "logs", label = "Open Red logs", kind = "Diagnostics" },
        }, {
            placeholder = "Inspect the error in the Agent pane or choose an action",
            status = "Enter selects · Escape keeps the diagnostic visible",
            presentation = "compact",
        }, { selected = M.setup_selected, cancelled = M.setup_cancelled })
    else
        M.report_agent_issue("Agent error: " .. event.message)
    end
end

red.on("agent:error", function(_, event)
    return M.failed(event)
end)

function M.session_lost(_, event)
    local session_id = util.text(red.state.session_id)
    local attempted = util.text(event.prompt)
    local message = util.text(event.message, M.backend_name() .. " stopped")
    if
        not M.is_current_session(util.text(event.session_id))
        and (session_id ~= "" or attempted == "")
    then
        return
    end
    red.state.backend_lost = true
    M.invalidate_model_catalog()
    M.collapse_activity(red.json.null)
    M.set_phase("idle", "")
    if session_id ~= "" then
        red.agent.archive_session(session_id)
    end
    M.reset_model_state()
    if attempted ~= "" then
        -- The core retries a message that never reached Codex in a new thread.
        red.ui.message(message .. "; retrying the saved prompt")
    else
        M.failed { session_id = "", message = message }
    end
end

red.on("agent:session_lost", M.session_lost)

function M.setup_selected(item)
    if item.id == "retry" then
        if M.queued_count() > 0 then
            red.agent.send_queued(util.text(red.state.transcript))
        else
            red.agent.reset(true)
        end
    elseif item.id == "logs" then
        red.ui.view_logs()
    end
end

function M.setup_cancelled(event)
    M.report_agent_issue("Agent prompt saved · :AgentSendQueued retries it")
end

function M.setup_ready(_, event)
    M.invalidate_model_catalog()
    if red.state.panel_created then
        M.prefetch_models()
    end
    if M.queued_count() > 0 and util.text(red.state.session_id) == "" then
        red.agent.send_queued(util.text(red.state.transcript))
    end
end

red.on("agent:credential_ready", M.setup_ready)
red.on("agent:backend_ready", M.setup_ready)

function M.finish_agent_turn()
    red.state.turn_model_info = {}
    M.refresh_model_header()
    M.finish_agent_message()
end

function M.finish_agent_message()
    if not red.state.streaming then
        return
    end
    local transcript = red.state.transcript
    if not util.ends_with(transcript, "\n") then
        transcript = transcript .. "\n"
    end
    red.state.transcript = transcript
    red.state.streaming = false
    local block_id = util.text(red.state.stream_block_id)
    red.state.stream_block_id = ""
    local timer = util.text(red.state.stream_timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
        red.state.stream_timer = ""
    end
    red.storage.set("transcript", transcript)
    M.flush_stream(block_id)
end

function M.append_transcript(role, text)
    M.append_transcript_block(role, text, "")
    red.storage.set("transcript", red.state.transcript)
end

function M.append_transcript_block(role, text, block_id)
    local transcript = red.state.transcript
    if red.state.streaming then
        if not util.ends_with(transcript, "\n") then
            transcript = transcript .. "\n"
        end
        red.state.streaming = false
        local timer = util.text(red.state.stream_timer)
        if timer ~= "" then
            red.time.cancel_timeout(timer)
            red.state.stream_timer = ""
        end
        red.state.stream_block_id = ""
        red.state.stream_delta = ""
        red.state.stream_trimmed = false
    end
    transcript = transcript .. role .. ": " .. text .. "\n"
    red.state.transcript = transcript
    local kind = "text"
    if role == "You" then
        kind = "user"
    elseif role == "Error" then
        kind = "error"
    end
    if block_id == "" then
        local generation = util.integer(red.state.block_generation) + 1
        red.state.block_generation = generation
        block_id = kind .. ":" .. generation
    end
    local blocks = red.state.transcript_blocks
    table.insert(blocks, { id = block_id, kind = kind, format = "plain", text = text })
    red.state.transcript_blocks = blocks
    M.render_conversation()
end

function M.stream_timeout(_, event)
    if event.timer_id ~= red.state.stream_timer then
        return
    end
    red.state.stream_timer = ""
    red.storage.set("transcript", red.state.transcript)
    M.flush_stream(util.text(red.state.stream_block_id))
end

red.on("timeout:callback", M.stream_timeout)

function M.flush_stream(block_id)
    local delta = util.text(red.state.stream_delta)
    local trimmed = red.state.stream_trimmed
    red.state.stream_delta = ""
    red.state.stream_trimmed = false
    if trimmed then
        M.render_conversation()
    elseif delta ~= "" then
        red.ui.append_text_panel("agent-conversation", block_id, delta)
    end
end

return M
