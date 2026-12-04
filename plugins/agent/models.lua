local red = require("red")
local util = red.util
local M = require("controller")

function M.model_rerouted(_, event)
    if event.session_id == "" or event.session_id ~= red.state.session_id then
        return
    end
    red.state.turn_model_info = { model = event.model }
    M.refresh_model_header()
end

red.on("agent:model_rerouted", M.model_rerouted)

function M.load_default_model()
    if
        red.state.session_id ~= ""
        or red.state.default_model_loading
        or M.pane_phase() ~= "idle"
    then
        return
    end
    red.state.default_model_loading = true
    red.agent.read_default_model(M.default_model_loaded)
end

function M.default_model_loaded(result)
    red.state.default_model_loading = false
    if util.text(result.error) ~= "" then
        return
    end
    red.state.default_model_info = result.model_info
    M.refresh_model_header()
end

function M.next_model_info()
    if M.model_name(red.state.accepted_model) ~= "" then
        return red.state.accepted_model
    end
    if M.model_name(red.state.model_info) ~= "" then
        return red.state.model_info
    end
    if red.state.session_id == "" then
        return red.state.default_model_info
    end
    return {}
end

function M.model_name(info)
    if not util.present(info) then
        return ""
    end
    return util.text(info.model)
end

function M.model_effort(info)
    if not util.present(info) then
        return ""
    end
    return util.text(info.effort)
end

function M.model_description(info)
    local name = M.model_name(info)
    local effort = M.model_effort(info)
    if name ~= "" and effort ~= "" then
        return name .. " · " .. effort
    end
    return name
end

function M.same_model(left, right)
    return M.model_name(left) == M.model_name(right)
        and M.model_effort(left) == M.model_effort(right)
end

function M.reset_model_state()
    red.state.model_info = {}
    red.state.turn_model_info = {}
    red.state.accepted_model = {}
    M.refresh_model_header()
end

function M.refresh_model_header()
    if not red.state.panel_created then
        return
    end
    if red.state.session_browser_open then
        M.refresh_session_browser_header()
        return
    end
    local current = red.state.model_info
    if M.model_name(current) == "" then
        current = M.next_model_info()
    end
    local running = red.state.turn_model_info
    local accepted = red.state.accepted_model
    local text = M.model_name(current)
    local secondary = M.model_effort(current)
    local next = {}
    if M.model_name(running) ~= "" then
        text = M.model_name(running)
        secondary = M.model_effort(running)
        if M.model_name(current) ~= "" and not M.same_model(running, current) then
            next = current
        end
    end
    if M.model_name(accepted) ~= "" and not M.same_model(accepted, current) then
        next = accepted
    end
    if text == "" then
        text = M.backend_name()
    end
    local compact = ""
    if M.model_name(next) ~= "" then
        secondary = "Next: " .. M.model_description(next)
        compact = text .. " → " .. M.model_name(next)
    end
    if M.is_restoring() then
        secondary = "restoring…"
        compact = ""
    end
    if text == red.state.model_header_text and secondary == red.state.model_header_secondary then
        return
    end
    red.state.model_header_text = text
    red.state.model_header_secondary = secondary
    red.ui.set_text_panel_header_detail("agent-conversation", {
        text = text,
        secondary = secondary,
        compact_text = compact,
        action = "model",
        shortcut = "Alt-m",
    })
end

function M.model_changed(_, event)
    if event.session_id == "" or event.session_id ~= red.state.session_id then
        return
    end
    if M.turn_running() and M.model_name(red.state.turn_model_info) == "" then
        red.state.turn_model_info = event.model_info
    end
    red.state.model_info = event.model_info
    red.state.accepted_model = {}
    M.refresh_model_header()
end

red.on("agent:model_changed", M.model_changed)

function M.choose_model()
    if red.state.session_browser_open then
        M.close_session_browser()
    end
    if M.is_restoring() then
        red.ui.message("Wait for the agent session to finish restoring")
        return
    end
    if red.state.model_picker_loading then
        return
    end
    red.state.model_picker_session = red.state.session_id
    local loading = not red.state.model_catalog_loaded
    local status = "This conversation only"
    if loading then
        status = "Loading models…"
    end
    local handle = red.ui.open_picker("Agent model", M.model_items(), {
        placeholder = "Search models…",
        initial_selection = M.current_catalog_model(),
        status = status,
        busy = loading,
        presentation = "compact",
        item_layout = "label_first",
    }, { selected = M.model_selected, cancelled = M.model_picker_cancelled })
    red.state.model_picker = handle
    M.prefetch_models()
end

red.command {
    name = "AgentModel",
    title = "Change agent model",
    category = "Agent",
    description = "Choose the model and reasoning effort for this conversation",
    aliases = { "change model", "reasoning effort" },
    scope = "global",
    run = M.choose_model,
}

function M.prefetch_models()
    if red.state.model_catalog_loaded or red.state.model_catalog_request ~= -1 then
        return
    end
    local request = red.agent.list_models(M.models_loaded)
    red.state.model_catalog_request = request
end

function M.invalidate_model_catalog()
    red.state.model_catalog = red.array()
    red.state.model_catalog_loaded = false
    red.state.model_catalog_request = -1
end

function M.current_catalog_model()
    local current = M.model_name(M.next_model_info())
    if current ~= "" then
        return current
    end
    for _, model in ipairs(red.state.model_catalog) do
        if util.boolean(model.isDefault) then
            return util.text(model.model)
        end
    end
    return ""
end

function M.model_picker_is_current()
    if red.state.model_picker_session ~= red.state.session_id then
        red.ui.message("The agent conversation changed; choose its model again")
        return false
    end
    return true
end

function M.models_loaded(result, request_id)
    if request_id ~= red.state.model_catalog_request then
        return
    end
    red.state.model_catalog_request = -1
    local error = util.text(result.error)
    if error == "" and #result.models == 0 then
        error = M.backend_name() .. " did not return any available models"
    end
    if error == "" then
        red.state.model_catalog = result.models
        red.state.model_catalog_loaded = true
    end
    local handle = red.state.model_picker
    if not util.present(handle) then
        return
    end
    if red.state.model_picker_session ~= red.state.session_id then
        red.state.model_picker = nil
        red.ui.close_picker(handle)
        return
    end
    red.ui.update_picker_busy(handle, false)
    if error ~= "" then
        red.ui.update_picker_status(handle, "Could not load models: " .. error)
        return
    end
    red.ui.update_picker_items(handle, M.model_items())
    red.ui.update_picker_selection(handle, M.current_catalog_model())
    red.ui.update_picker_status(handle, "This conversation only")
end

function M.model_items()
    local current = M.current_catalog_model()
    local items = red.array()
    for _, model in ipairs(red.state.model_catalog) do
        local id = util.text(model.model)
        local icon = ""
        if id == current then
            icon = "✓"
        end
        table.insert(items, {
            id = id,
            icon = icon,
            label = util.text(model.displayName, id),
            detail = util.text(model.description),
            data = model,
        })
    end
    return items
end

function M.model_selected(item)
    red.state.model_picker = nil
    if not M.model_picker_is_current() then
        return
    end
    local model = item.data
    local effort = M.model_effort(M.next_model_info())
    local selected_effort = util.text(model.defaultReasoningEffort)
    local items = red.array()
    for _, option in ipairs(model.supportedReasoningEfforts) do
        local id = util.text(option.reasoningEffort)
        if id == effort then
            selected_effort = id
        end
        table.insert(items, {
            id = id,
            label = id,
            detail = util.text(option.description),
            data = { model = model.model, effort = id },
        })
    end
    red.state.model_selection = { model = model.model }
    if #items == 0 then
        M.apply_model_selection()
        return
    end
    red.ui.open_picker("Reasoning effort", items, {
        placeholder = "Choose reasoning effort…",
        initial_selection = selected_effort,
        status = util.text(model.displayName, model.model),
        presentation = "compact",
        item_layout = "label_first",
    }, { selected = M.model_effort_selected, cancelled = M.model_picker_cancelled })
end

function M.model_effort_selected(item)
    red.state.model_selection = item.data
    M.apply_model_selection()
end

function M.apply_model_selection()
    if not M.model_picker_is_current() then
        return
    end
    red.state.model_picker_loading = true
    red.agent.set_model(red.state.model_picker_session, red.state.model_selection, M.model_set)
end

function M.model_set(result)
    red.state.model_picker_loading = false
    if not M.model_picker_is_current() then
        return
    end
    local error = util.text(result.error)
    if error ~= "" then
        M.invalidate_model_catalog()
        red.ui.message("Could not change " .. M.backend_name() .. " model: " .. error)
        return
    end
    if M.model_name(result.model_info) ~= "" then
        red.state.model_info = result.model_info
        red.state.accepted_model = {}
    elseif not M.same_model(red.state.model_selection, red.state.model_info) then
        red.state.accepted_model = red.state.model_selection
    end
    M.refresh_model_header()
    red.ui.message("Agent model selected: " .. M.model_description(red.state.model_selection))
end

function M.model_picker_cancelled(event)
    red.state.model_picker = nil
end

return M
