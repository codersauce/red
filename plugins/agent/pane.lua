local red = require("red")
local util = red.util
local M = require("controller")

function M.idle_pane_state()
    return {
        phase = "idle",
        queued = red.array(),
        paused = false,
        stop_failed = false,
        recap_pending = false,
        resume_pending = false,
    }
end

function M.pane_phase()
    return util.text(red.state.pane.phase, "idle")
end

function M.turn_running()
    local phase = M.pane_phase()
    return phase == "working" or phase == "stopping"
end

function M.is_restoring()
    return M.pane_phase() == "restoring"
end

function M.queued_count()
    return #red.state.pane.queued
end

function M.pane_turn_id()
    local turn_id = ""
    if util.present(red.state.pane.turn_id) then
        local value = red.state.pane.turn_id
        turn_id = value
    end
    return turn_id
end

function M.working_verb()
    local verbs = {
        "Thinking…",
        "Pondering…",
        "Mulling it over…",
        "Reading the room…",
        "Connecting the dots…",
        "Sketching a plan…",
        "Untangling…",
        "Brewing ideas…",
    }
    local turn = util.integer(red.state.sent_turns, 1) - 1
    if turn < 0 then
        turn = 0
    end
    return util.text(verbs[turn % #verbs + 1], "Thinking…")
end

function M.commit_sent_prompt(prompt)
    red.state.committed_prompt_id = prompt.id
    if red.state.resume_hint ~= "" then
        red.state.resume_hint = ""
        red.ui.set_text_panel_composer_state("agent-conversation", true, "")
    end
    M.append_transcript_block("You", prompt.text, prompt.id)
    if red.state.focus_panel_on_first_prompt then
        red.state.focus_panel_on_first_prompt = false
        red.ui.focus_text_panel_composer("agent-conversation")
    end
    red.state.sent_turns = util.integer(red.state.sent_turns) + 1
    red.state.ui_phase = "waiting"
    red.state.ui_label = M.working_verb()
    red.storage.set("transcript", red.state.transcript)
end

function M.pane_state_changed(_, event)
    local previous = red.state.pane
    local session_id = ""
    if util.present(event.session_id) then
        local value = event.session_id
        session_id = value
    end
    if session_id ~= util.text(red.state.session_id) and session_id == "" then
        M.reset_model_state()
    end
    red.state.pane = event
    red.state.session_id = session_id
    local phase = M.pane_phase()
    local was = util.text(previous.phase, "idle")
    if phase == "stopping" and was ~= "stopping" then
        -- Restart elapsed time so the status measures cancellation latency.
        red.ui.set_text_panel_status("agent-conversation")
    end
    if phase ~= "working" and phase ~= "stopping" and (was == "working" or was == "stopping") then
        red.state.turn_model_info = {}
        M.refresh_model_header()
    elseif was == "restoring" and phase ~= "restoring" then
        -- Clear the header's "restoring…" once the thread is back.
        M.refresh_model_header()
    elseif previous.backend_name ~= event.backend_name then
        -- A pane restored at startup is drawn before the core names the agent.
        M.refresh_model_header()
    end
    local had_session = false
    if util.present(previous.session_id) then
        local value = previous.session_id
        had_session = value ~= ""
    end
    if red.state.panel_created then
        if phase == "restoring" and was ~= "restoring" then
            -- Messages typed now are sent as soon as the thread is back.
            red.ui.set_text_panel_composer_state(
                "agent-conversation",
                true,
                "Reconnecting to " .. M.backend_name() .. "… you can keep typing"
            )
        elseif was == "restoring" or session_id ~= "" and not had_session then
            -- A live thread replaces any "archived conversation" hint.
            red.ui.set_text_panel_composer_state(
                "agent-conversation",
                true,
                M.ready_composer_hint()
            )
        end
    end
    M.sync_interruption()
    local grew = M.queued_count() > #previous.queued
    local committed = false
    if util.present(red.state.pane.in_flight) then
        local prompt = red.state.pane.in_flight
        if prompt.id ~= red.state.committed_prompt_id then
            M.commit_sent_prompt(prompt)
            committed = true
        end
    end
    M.render_conversation()
    M.render_status()
    if committed then
        -- Paint the sent message before the turn starts streaming.
        red.editor.refresh()
    end
    if grew then
        -- Paint a newly queued message right away instead of on the next frame.
        red.editor.refresh()
        if M.turn_running() then
            local waiting = "it sends when this turn ends"
            if M.queued_count() > 1 then
                waiting = M.queued_count() .. " waiting · they send in order"
            end
            red.ui.message("Agent is busy · follow-up queued · " .. waiting)
        end
    end
end

red.on("agent:pane_state", M.pane_state_changed)

function M.session_created(_, event)
    M.resolve_agent_issue()
    red.state.backend_lost = false
    -- The core adopts the thread and sends any waiting message; the pane only
    -- refreshes what it shows for the new conversation.
    if event.session_id ~= util.text(red.state.session_id) then
        -- The initial model can arrive before the core publishes pane state.
        if util.text(red.state.session_id) == "" then
            red.state.session_id = event.session_id
        end
        red.state.model_info = {}
        red.state.turn_model_info = {}
    end
    M.ensure_conversation_panel()
    M.render_conversation()
    M.refresh_model_header()
    red.ui.message("Agent session started")
end

red.on("agent:session_created", M.session_created)

function M.prompt()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    M.prepare_saved_conversation()
    if red.state.interruption_id ~= "" and red.state.interruption_lost_backend then
        M.open_conversation()
        M.choose_interruption()
        return
    end
    if M.is_restoring() then
        M.ensure_conversation_panel()
        red.ui.focus_text_panel_composer("agent-conversation")
        return
    end
    local has_live_session = util.text(red.state.session_id) ~= ""
    local has_restored_conversation = M.queued_count() == 0
        and red.text.trim(util.text(red.state.transcript)) ~= ""
    -- A held prompt lives in the pane, where its paused status and actions show.
    if
        has_live_session
        or has_restored_conversation
        or M.pane_phase() ~= "idle"
        or M.queued_count() > 0
    then
        local was_created = red.state.panel_created
        M.ensure_conversation_panel()
        if not was_created then
            M.render_conversation()
        end
        if not has_live_session and red.state.pane.recap_pending then
            red.ui.set_text_panel_composer_state(
                "agent-conversation",
                true,
                "Archived conversation · next message starts a new session"
            )
        end
        red.ui.focus_text_panel_composer("agent-conversation")
        return
    end
    red.storage.read("prompt_history", M.prompt_history_loaded)
end

red.command {
    name = "Agent",
    title = "Ask the agent",
    category = "Agent",
    description = "Open the agent prompt",
    aliases = { "ask ai", "chat" },
    scope = "global",
    run = M.prompt,
}
red.command {
    name = "AgentPrompt",
    title = "Open agent prompt",
    category = "Agent",
    description = "Ask a question in the active agent session",
    aliases = { "ask ai", "chat" },
    scope = "global",
    run = M.prompt,
}

function M.toggle_conversation()
    if red.state.panel_open then
        M.close_conversation()
    else
        M.prepare_saved_conversation()
        local was_created = red.state.panel_created
        M.ensure_conversation_panel()
        if not was_created then
            M.render_conversation()
            red.ui.focus_text_panel_composer("agent-conversation")
        else
            red.ui.restore_panel_focus("agent-conversation")
        end
    end
end

red.command {
    name = "AgentToggle",
    title = "Toggle agent conversation",
    category = "Agent",
    description = "Show or hide the agent conversation pane",
    aliases = { "toggle chat" },
    scope = "global",
    run = M.toggle_conversation,
}

function M.open_conversation()
    M.prepare_saved_conversation()
    local was_created = red.state.panel_created
    if not was_created then
        M.ensure_conversation_panel()
        M.render_conversation()
    end
    if was_created and not red.state.panel_open then
        M.load_default_model()
        M.prefetch_models()
    end
    -- An explicit open wins over a recovered hidden-pane preference.
    red.ui.set_panel_visible("agent-conversation", true)
    red.state.panel_open = true
    red.ui.focus_text_panel_composer("agent-conversation")
end

red.command {
    name = "AgentOpen",
    title = "Open agent conversation",
    category = "Agent",
    description = "Show and focus the conversation pane without opening a prompt",
    aliases = { "show chat", "open chat" },
    scope = "global",
    run = M.open_conversation,
}

function M.ensure_conversation_panel()
    if not red.state.panel_created then
        red.ui.create_text_panel("agent-conversation", {
            side = "left",
            width = 62,
            title = "Agent",
            composer = { placeholder = "Ask a follow-up…", rows = 3 },
            header_actions = {
                {
                    id = "agent_follow",
                    key = "Alt-f",
                    label = "Follow",
                    compact_label = "Follow",
                    description = "Toggle the agent edit preview",
                    show_in_header = true,
                },
                {
                    id = "sessions",
                    key = "Alt-s",
                    label = "sessions",
                    compact_label = "sessions",
                    description = "Browse previous sessions",
                    show_in_header = false,
                },
                {
                    id = "new",
                    key = "Alt-n",
                    label = "new",
                    compact_label = "new",
                    description = "Start a new conversation",
                    show_in_header = false,
                },
                {
                    id = "clear",
                    key = "Alt-c",
                    label = "clear",
                    compact_label = "clear",
                    description = "Clear the conversation",
                    show_in_header = false,
                },
                {
                    id = "close",
                    key = "Alt-w",
                    label = "×",
                    compact_label = "×",
                    description = "Close the pane",
                    show_in_header = true,
                },
            },
        })
        -- Keep Follow and Close available while the composer has focus.
        red.state.panel_created = true
        if #red.state.prompt_history > 0 then
            M.sync_text_panel_prompt_history()
        else
            red.storage.read("prompt_history", M.docked_prompt_history_loaded)
        end
        red.state.model_header_text = ""
        red.state.model_header_secondary = ""
        if red.state.resume_hint ~= "" then
            red.ui.set_text_panel_composer_state("agent-conversation", true, red.state.resume_hint)
        end
        M.prefetch_models()
        M.refresh_model_header()
        M.load_default_model()
        red.state.panel_open = true
        red.state.focus_panel_on_first_prompt = true
        return
    end
    if not red.state.panel_open then
        red.ui.set_panel_visible("agent-conversation", true)
        red.state.panel_open = true
        M.load_default_model()
        M.prefetch_models()
    end
end

function M.restore_conversation_pane(_, event)
    for _, pane in ipairs(event.panels) do
        if pane.id == "agent-conversation" and util.boolean(pane.visible) then
            -- A pane reopened at launch is about to be used: resume right away.
            M.prepare_saved_conversation()
            local was_created = red.state.panel_created
            M.ensure_conversation_panel()
            if not was_created then
                M.render_conversation()
            end
            return
        end
    end
end

red.on("editor:panes_restore", M.restore_conversation_pane)

function M.prompt_history_loaded(result)
    local history = M.merged_prompt_history(result)
    red.state.prompt_history = history
    M.sync_text_panel_prompt_history()
    red.ui.open_composer(
        "Agent prompt",
        "",
        history,
        { submitted = M.prompt_submitted, cancelled = M.prompt_cancelled }
    )
end

function M.docked_prompt_history_loaded(result)
    local history = M.merged_prompt_history(result)
    red.state.prompt_history = history
    M.sync_text_panel_prompt_history()
end

function M.merged_prompt_history(result)
    local history = red.array()
    for _, entry in ipairs(red.state.prompt_history) do
        local text = util.text(entry)
        if red.text.trim(text) ~= "" and not util.contains(history, text) and #history < 50 then
            table.insert(history, text)
        end
    end
    if util.present(result.value) then
        for _, entry in ipairs(result.value) do
            local text = util.text(entry)
            if red.text.trim(text) ~= "" and not util.contains(history, text) and #history < 50 then
                table.insert(history, text)
            end
        end
    end
    return history
end

function M.sync_text_panel_prompt_history()
    if red.state.panel_created then
        red.ui.set_text_panel_composer_history("agent-conversation", red.state.prompt_history)
    end
end

function M.prompt_submitted(text)
    if red.text.trim(text) == "" then
        return
    end
    local history = { text }
    for _, entry in ipairs(red.state.prompt_history) do
        if entry ~= text and #history < 50 then
            table.insert(history, entry)
        end
    end
    red.state.prompt_history = history
    M.sync_text_panel_prompt_history()
    red.storage.set("prompt_history", history)
    M.ensure_conversation_panel()
    if red.state.streaming then
        red.state.stream_trimmed = true
    end
    -- The core decides whether to start a thread, send now, or queue.
    red.agent.submit(text, util.text(red.state.transcript))
end

function M.turn_started(_, event)
    if M.is_current_session(event.session_id) then
        red.state.turn_model_info = red.state.model_info
        M.refresh_model_header()
    end
    if not M.is_current_session(event.session_id) then
        return
    end
    M.resolve_agent_issue()
    M.set_phase("waiting", M.working_verb())
end

red.on("agent:turn_started", M.turn_started)

function M.is_stale_turn(turn_id)
    local ended = ""
    if util.present(turn_id) then
        local value = turn_id
        ended = value
    end
    local current = M.pane_turn_id()
    return ended ~= "" and current ~= "" and ended ~= current
end

function M.set_phase(phase, label)
    red.state.ui_phase = phase
    red.state.ui_label = label
    M.render_status()
end

function M.render_status()
    local phase = M.pane_phase()
    local queued = M.queued_count()
    if phase == "idle" then
        if red.state.pane.paused and queued > 0 then
            red.ui.set_text_panel_status("agent-conversation", {
                busy = false,
                label = queued .. " held · :AgentSendQueued to send",
                stream = false,
            })
            return
        end
        red.ui.set_text_panel_status("agent-conversation")
        return
    end
    local label = "Working…"
    if phase == "starting" then
        label = "Starting agent…"
    elseif phase == "restoring" then
        label = "Restoring session…"
    elseif phase == "stopping" then
        label = "Stopping…"
    elseif red.state.pane.stop_failed then
        label = "Stop failed · Ctrl-C to retry"
    elseif util.text(red.state.ui_label) ~= "" then
        label = red.state.ui_label
    end
    -- While a thread starts, the waiting message is the next turn, not a backlog.
    if queued > 0 and (phase == "working" or phase == "stopping") then
        label = label .. " · " .. queued .. " queued"
    end
    red.ui.set_text_panel_status(
        "agent-conversation",
        { busy = true, label = label, stream = red.state.streaming }
    )
end

return M
