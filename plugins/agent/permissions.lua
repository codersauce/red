local red = require("red")
local util = red.util
local M = require("controller")

function M.permission_requested(_, event)
    if not M.is_current_session(event.session_id) then
        return
    end
    red.state.permission_request_id = event.request_id
    local items = red.array()
    for _, option in ipairs(event.options) do
        table.insert(items, {
            id = option.option_id,
            label = option.name,
            kind = "Permission",
            annotation = util.text(option.kind, "permission") .. " · " .. option.option_id,
            data = { option_id = option.option_id },
        })
    end
    red.ui.open_picker("Agent permission", items, {
        placeholder = "Choose an exact option from the agent",
        status = #items .. " options",
        presentation = "compact",
        item_layout = "label_first",
    }, { selected = M.permission_selected, cancelled = M.permission_cancelled })
end

red.on("agent:permission_requested", M.permission_requested)

function M.permission_selected(item)
    red.agent.permission_response(
        red.state.permission_request_id,
        util.get(item, "data", "option_id")
    )
    red.state.permission_request_id = ""
end

function M.is_current_session(session_id)
    return session_id == "" or session_id == util.text(red.state.session_id)
end

function M.permission_cancelled(event)
    red.agent.permission_response(red.state.permission_request_id, "")
    red.state.permission_request_id = ""
end

function M.normal_style()
    return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
end

function M.muted_style()
    return M.normal_style()
end

function M.heading_style()
    local style = M.normal_style()
    style.bold = true
    return style
end

function M.success_style()
    return M.normal_style()
end

function M.warning_style()
    local style = M.normal_style()
    style.bold = true
    return style
end

function M.deactivate()
    local session_id = util.text(red.state.session_id)
    if session_id ~= "" then
        red.agent.close_session(session_id)
    end
    red.ui.set_text_panel_status("agent-conversation")
    M.reset_model_state()
    red.state.permission_request_id = ""
    local timer = util.text(red.state.stream_timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
        red.state.stream_timer = ""
    end
end

red.lifecycle("deactivate", M.deactivate)

function M.report_agent_issue(message)
    red.ui.publish_issue(
        "agent:" .. util.text(red.state.session_id),
        message,
        "Open Agent with Space A; retry/recover the turn, send held prompts with :AgentSendQueued, or discard them with :AgentDiscardQueued."
    )
end

function M.resolve_agent_issue()
    red.ui.resolve_issue("agent:" .. util.text(red.state.session_id))
    red.ui.resolve_issue("agent:")
end

return M
