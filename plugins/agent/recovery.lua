local red = require("red")
local util = red.util
local M = require("controller")

function M.transcript_restored(_, event)
    -- A first-use workspace choice can change storage after the composer
    -- opened. Only queued prompts belong in both the old and new views.
    if M.pane_phase() == "starting" and red.state.pane.backend == "claude" then
        local history = red.array()
        for _, prompt in ipairs(red.state.pane.queued) do
            table.insert(history, 1, prompt.text)
        end
        red.state.prompt_history = history
        red.storage.read("prompt_history", function(result)
            M.docked_prompt_history_loaded(result)
            red.storage.set("prompt_history", red.state.prompt_history)
        end)
    end
    red.state.activity_history = red.array()
    local transcript = util.text(event.transcript)
    local blocks = M.legacy_transcript_blocks(transcript)
    local generation = #blocks
    red.state.transcript = transcript
    red.state.transcript_blocks = blocks
    red.state.block_generation = generation
    red.state.streaming = false
    red.state.stream_block_id = ""
    red.state.stream_delta = ""
    red.state.stream_trimmed = false
    M.render_conversation()
end

red.on("agent:transcript_restored", M.transcript_restored)

local function conversation_id(event)
    local id = util.text(event.session_id)
    if id == "" then
        return util.text(event.thread_id)
    end
    return id
end

local function shows_session(session_id)
    -- A transcript saved by an earlier launch may be stale; the provider's copy wins.
    return session_id ~= ""
        and util.text(red.state.session_id) == session_id
        and #red.state.transcript_blocks > 0
        and red.state.resume_age == ""
end

function M.push_resume_divider(age)
    local blocks = red.state.transcript_blocks
    table.insert(blocks, {
        id = "resume-notice",
        kind = "activity",
        format = "plain",
        text = "↺ Picked up where you left off " .. age,
    })
    red.state.transcript_blocks = blocks
    M.render_conversation()
end

function M.conversation_restore_pending(_, event)
    -- The core resumes the thread; the pane shows the saved conversation meanwhile.
    -- A bridge restart abandons any session switch that had not completed.
    red.state.session_switch_target = ""
    red.state.model_info = event.model_info
    red.state.accepted_model = {}
    red.state.turn_model_info = {}
    if shows_session(conversation_id(event)) then
        -- The provider stopped under us. Keep what streamed so far; the core marks a
        -- running turn as interrupted and the notice follows with the snapshot.
        red.state.backend_lost = true
        M.finish_agent_message()
        M.collapse_activity(red.json.null)
    else
        M.load_conversation(event)
    end
    red.state.activity_block_id = ""
    red.state.activity_rows = red.array()
    red.state.thought = ""
    M.ensure_conversation_panel()
    M.refresh_model_header()
    red.ui.set_text_panel_composer_state(
        "agent-conversation",
        true,
        "Reconnecting to " .. M.backend_name() .. "… you can keep typing"
    )
end

red.on("agent:conversation_restore_pending", M.conversation_restore_pending)

function M.conversation_resumable(_, event)
    -- Saved by an earlier launch. The core resumes the thread when the pane
    -- opens or the next message is sent.
    red.state.model_info = event.model_info
    red.state.accepted_model = {}
    red.state.turn_model_info = {}
    M.load_conversation(event)
    local age = util.text(event.age, "earlier")
    red.state.resume_hint = "Continuing · :AgentNew starts fresh"
    red.state.resume_age = age
    M.push_resume_divider(age)
    if red.state.panel_created then
        red.ui.set_text_panel_composer_state("agent-conversation", true, red.state.resume_hint)
    end
    M.refresh_model_header()
end

red.on("agent:conversation_resumable", M.conversation_resumable)

function M.session_restored(_, event)
    local switching = red.state.session_switch_target ~= ""
    -- An interruption from the loss was already shown; a later failure is not one.
    red.state.backend_lost = false
    red.state.model_info = event.model_info
    red.state.accepted_model = {}
    red.state.turn_model_info = {}
    if switching then
        red.state.resume_hint = ""
        red.state.resume_age = ""
    end
    -- Decided before naming the thread below, which would make it look shown.
    local session_id = conversation_id(event)
    local shown = shows_session(session_id)
    -- The thread's model follows in its own event, which can arrive before the
    -- pane state names the restored thread.
    red.state.session_id = session_id
    if not shown then
        local age = red.state.resume_age
        M.load_conversation(event)
        if age ~= "" then
            red.state.resume_age = ""
            M.push_resume_divider(age)
        end
    end
    red.state.session_switch_target = ""
    M.set_phase("idle", "")
    red.ui.set_text_panel_composer_state("agent-conversation", true, red.state.resume_hint)
    M.refresh_model_header()
    if switching then
        red.ui.message("Agent session restored")
    end
end

red.on("agent:session_restored", M.session_restored)

function M.ready_composer_hint()
    if util.text(red.state.session_id) == "" and red.state.pane.recap_pending then
        return "Archived conversation · next message starts a new session"
    end
    return red.state.resume_hint
end

function M.prepare_saved_conversation()
    if red.state.pane.resume_pending then
        red.agent.prepare()
    end
    if red.state.resume_hint ~= "" and red.state.panel_created then
        red.ui.set_text_panel_composer_state("agent-conversation", true, red.state.resume_hint)
    end
end

function M.sync_interruption()
    local shown = red.state.interruption_id
    local current = ""
    local text = ""
    if util.present(red.state.pane.interrupted) then
        local prompt = red.state.pane.interrupted
        current = prompt.id
        text = prompt.text
    end
    if current == shown then
        return
    end
    if shown ~= "" then
        -- Answered: the choices go, the notice stays as history.
        local kept = red.array()
        for _, block in ipairs(red.state.transcript_blocks) do
            if not util.starts_with(block.id, "interruption-choice:") then
                table.insert(kept, block)
            end
        end
        red.state.transcript_blocks = kept
        red.state.interruption_id = ""
        M.render_conversation()
    end
    if current ~= "" then
        M.show_interruption(current)
    end
end

function M.show_interruption(prompt_id)
    M.finish_agent_message()
    M.collapse_activity(red.json.null)
    M.set_phase("idle", "")
    local lost_backend = red.state.backend_lost
    red.state.interruption_id = prompt_id
    red.state.backend_lost = false
    red.state.interruption_lost_backend = lost_backend
    local queued = M.queued_count()
    if lost_backend then
        local notice =
            M.backend_name() .. " stopped before finishing this reply. The conversation is saved and edits it already made are still applied. Nothing more will be sent until you choose what to do."
        if queued > 0 then
            notice = notice .. " (" .. queued .. " queued follow-up(s) are waiting.)"
        end
        M.append_transcript_block("Error", notice, "interruption:" .. prompt_id)
    end
    -- A turn that failed while Codex kept running already shows its error;
    -- it only needs the way forward.
    local blocks = red.state.transcript_blocks
    table.insert(blocks, {
        id = "interruption-choice:retry",
        kind = "action",
        format = "plain",
        text = "↻ Retry the message",
    })
    table.insert(blocks, {
        id = "interruption-choice:continue",
        kind = "action",
        format = "plain",
        text = "→ Ask " .. M.backend_name() .. " to continue where it stopped",
    })
    table.insert(blocks, {
        id = "interruption-choice:dismiss",
        kind = "action",
        format = "plain",
        text = "✕ Leave it here",
    })
    table.insert(blocks, {
        id = "interruption-choice:hint",
        kind = "activity",
        format = "plain",
        text = "Tab, then ]l to a choice and Enter · or :AgentRecover · or type a new message",
    })
    red.state.transcript_blocks = blocks
    M.render_conversation()
    red.storage.set("transcript", red.state.transcript)
    if lost_backend then
        M.report_agent_issue(M.backend_name() .. " stopped mid-reply · Space A to choose what to do")
    end
end

function M.choose_interruption()
    if red.state.interruption_id == "" then
        red.ui.message("No interrupted agent reply")
        return
    end
    red.ui.open_picker(M.backend_name() .. " stopped mid-reply", {
        { id = "retry", label = "Retry the message", kind = "Resend" },
        { id = "continue", label = "Continue where it stopped", kind = "Resume" },
        { id = "dismiss", label = "Leave it here", kind = "Keep" },
    }, {
        placeholder = "What should happen with the cut-off reply?",
        status = "Edits it already made stay applied · Escape decides later",
        presentation = "compact",
    }, { selected = M.interruption_selected, cancelled = M.interruption_cancelled })
end

red.command {
    name = "AgentRecover",
    title = "Recover an interrupted agent reply",
    category = "Agent",
    description = "Retry, continue, or leave a reply that stopped midway",
    aliases = { "retry agent", "continue agent" },
    scope = "global",
    run = M.choose_interruption,
}

function M.interruption_selected(item)
    M.resolve_interruption(item.id)
end

function M.interruption_cancelled(event)
    red.ui.message("Interrupted reply kept · :AgentRecover decides later")
end

function M.resolve_interruption(choice)
    if red.state.interruption_id == "" then
        return
    end
    M.resolve_agent_issue()
    red.agent.resolve_interruption(choice, util.text(red.state.transcript))
    if choice == "dismiss" then
        local message = "Left the interrupted reply as it is"
        if M.queued_count() > 0 then
            message = message
                .. " · "
                .. M.queued_count()
                .. " queued · :AgentSendQueued sends them"
        end
        red.ui.message(message)
    end
end

function M.session_restore_failed(_, event)
    if
        red.state.session_switch_target ~= ""
        and event.session_id == red.state.session_switch_target
    then
        red.state.session_switch_target = ""
        M.set_phase("idle", "")
        red.ui.set_text_panel_composer_state("agent-conversation", true, M.ready_composer_hint())
        M.refresh_model_header()
        red.ui.message("Could not switch Agent sessions: " .. event.message)
        return
    end
    -- A thread the pane already left, as after :AgentNew, failing late is not
    -- this conversation's business.
    local failed = util.text(event.session_id)
    if failed ~= "" and failed ~= util.text(red.state.session_id) then
        return
    end
    -- The next message starts a recap-seeded thread, not a continuation.
    red.state.resume_age = ""
    red.state.resume_hint = ""
    -- The core forgets the thread and replays the transcript on the next message.
    M.reset_model_state()
    M.ensure_conversation_panel()
    M.set_phase("idle", "")
    red.ui.set_text_panel_composer_state(
        "agent-conversation",
        true,
        "Archived conversation · next message starts a new session"
    )
    red.ui.message("Agent session could not be restored: " .. event.message)
end

red.on("agent:session_restore_failed", M.session_restore_failed)

return M
