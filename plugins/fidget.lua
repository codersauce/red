-- Compact LSP progress overlay with grouped tokens and bounded animation timers.
--
-- Progress tokens are scoped by server identity, terminal resizes recompute placement,
-- and completion schedules removal rather than blocking the editor. Deactivation cancels
-- animation and completion timers before removing the overlay.
local red = require("red")
local util = red.util
local M = {}

function M.initial_state()
    return { items = red.array(), done_timers = red.array(), animation = "", frame = 0 }
end

function M.initialize_fidget()
    red.editor.info(M.info_loaded)
end

red.lifecycle("activate", M.initialize_fidget)

function M.info_loaded(info)
    red.state.info = info
    red.ui.create_overlay("fidget-progress", {
        align = "bottom",
        x_padding = 1,
        y_padding = 0,
        relative = "editor",
        max_width = 60,
        overflow = "truncate_left",
        truncate_marker = "…",
    })
    M.refresh()
end

function M.resized(_, size)
    local info = red.state.info
    if not util.present(info) then
        return
    end
    info.size = size
    red.state.info = info
    M.refresh()
end

red.on("editor:resize", M.resized)

function M.progress(_, event)
    local kind = ""
    local details = {}
    if util.kind(event.value) == "begin" then
        local value = event.value
        kind = "begin"
        details = value
    elseif util.kind(event.value) == "report" then
        local value = event.value
        kind = "report"
        details = value
    elseif util.kind(event.value) == "end" then
        local value = event.value
        kind = "end"
        details = value
    else
        return
    end
    if util.present(event.kind) then
        local override_kind = event.kind
        kind = override_kind
    end
    if not util.present(event.token) or kind ~= "begin" and kind ~= "report" and kind ~= "end" then
        return
    end
    local token = util.text(event.token)
    if token == "" then
        token = "" .. util.integer(event.token, -1)
    end
    local group = "LSP"
    if util.present(event.lsp_client) then
        local client = event.lsp_client
        if client.name ~= "" then
            group = client.name
        end
    end
    if group == "rust_analyzer" then
        group = "rust-analyzer"
    end
    local message = M.optional_text(event.message, M.optional_text(details.message, ""))
    if message == "" then
        if kind == "end" then
            message = "Completed"
        else
            message = "In progress..."
        end
    end
    local percentage = details.percentage
    if util.present(event.percentage) then
        local override_percentage = event.percentage
        percentage = override_percentage
    end
    if kind ~= "end" then
        if util.present(percentage) then
            local value = percentage
            message = message .. " (" .. util.integer(value) .. "%)"
        end
    end
    local title = M.optional_text(event.title, M.optional_text(details.title, ""))
    local items = red.array()
    local found = false
    for _, item in ipairs(red.state.items) do
        local item = util.copy(item)
        if item.token == token and item.group == group then
            item.message = message
            if title ~= "" then
                item.title = title
            end
            item.done = kind == "end"
            found = true
        end
        table.insert(items, item)
    end
    if not found then
        -- Refresh groups progress items quadratically; retain a small, useful ceiling.
        if #items < 32 then
            table.insert(items, {
                token = token,
                group = group,
                message = message,
                title = title,
                done = kind == "end",
            })
            found = true
        end
    end
    red.state.items = items
    if not found then
        return
    end
    if kind == "end" then
        M.schedule_done(group, token)
        if not M.has_active() then
            M.cancel_animation()
        end
    else
        M.clear_done_timer(group, token)
        M.start_animation()
    end
    M.refresh()
end

red.on("lsp:progress", M.progress)

function M.schedule_done(group, token)
    M.clear_done_timer(group, token)
    local timer = red.time.set_timeout(3000)
    local timers = util.append(red.state.done_timers, { id = timer, group = group, token = token })
    red.state.done_timers = timers
end

function M.clear_done_timer(group, token)
    local timers = red.array()
    for _, timer in ipairs(red.state.done_timers) do
        if timer.group ~= group or timer.token ~= token then
            table.insert(timers, timer)
        else
            local timer_id = util.text(timer.id)
            if timer_id ~= "" then
                red.time.cancel_timeout(timer_id)
            end
        end
    end
    red.state.done_timers = timers
end

function M.cancel_animation()
    local animation = util.text(red.state.animation)
    if animation ~= "" then
        red.time.cancel_timeout(animation)
    end
    red.state.animation = ""
end

function M.start_animation()
    if util.text(red.state.animation) ~= "" or not M.has_active() then
        return
    end
    red.state.animation = red.time.set_timeout(100)
end

function M.timeout_callback(_, event)
    if event.timer_id == red.state.animation then
        red.state.animation = ""
        red.state.frame = util.integer(red.state.frame) + 1
        M.refresh()
        M.start_animation()
        return
    end
    local timers = red.array()
    for _, timer in ipairs(red.state.done_timers) do
        if timer.id == event.timer_id then
            M.remove_item(timer.group, timer.token)
        else
            table.insert(timers, timer)
        end
    end
    red.state.done_timers = timers
    M.refresh()
end

red.on("timeout:callback", M.timeout_callback)

function M.remove_item(group, token)
    local items = red.array()
    for _, item in ipairs(red.state.items) do
        if item.group ~= group or item.token ~= token then
            table.insert(items, item)
        end
    end
    red.state.items = items
end

function M.has_active()
    for _, item in ipairs(red.state.items) do
        if not util.boolean(item.done) then
            return true
        end
    end
    return false
end

function M.spinner()
    local frames = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }
    return util.text(frames[util.integer(red.state.frame) % 10 + 1], "⠋")
end

function M.refresh()
    local groups = red.array()
    for _, item in ipairs(red.state.items) do
        if not util.contains(groups, item.group) then
            table.insert(groups, item.group)
        end
    end
    local lines = red.array()
    for _, group in ipairs(groups) do
        if #lines > 0 then
            table.insert(lines, { "--", M.message_style() })
        end
        local icon = "✔"
        if M.group_active(group) then
            icon = M.spinner()
        end
        table.insert(lines, { group .. " " .. icon, M.header_style() })
        local count = 0
        for _, item in ipairs(red.state.items) do
            if item.group == group and count < 16 then
                local text = item.message
                if util.text(item.title) ~= "" then
                    text = text .. " " .. item.title
                end
                table.insert(lines, { text, M.message_style() })
                count = count + 1
            end
        end
    end
    local rendered = red.array()
    for _, line in ipairs(util.reversed(lines)) do
        table.insert(rendered, { util.text(line[1]), line[2] })
    end
    red.ui.update_overlay("fidget-progress", rendered)
end

function M.group_active(group)
    for _, item in ipairs(red.state.items) do
        if item.group == group and not util.boolean(item.done) then
            return true
        end
    end
    return false
end

function M.optional_text(value, fallback)
    if util.present(value) then
        local text = value
        return text
    end
    return fallback
end

function M.header_style()
    local info = red.state.info
    if not util.present(info) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    local style = info.theme.ui_style.popup_title
    if not util.present(style) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    style.bg = red.json.null
    return style
end

function M.message_style()
    local info = red.state.info
    if not util.present(info) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    local style = info.theme.ui_style.muted
    if not util.present(style) then
        return { fg = red.json.null, bg = red.json.null, bold = false, italic = false }
    end
    style.bg = red.json.null
    return style
end

function M.deactivate()
    M.cancel_animation()
    for _, timer in ipairs(red.state.done_timers) do
        local timer_id = util.text(timer.id)
        if timer_id ~= "" then
            red.time.cancel_timeout(timer_id)
        end
    end
    red.state.items = red.array()
    red.state.animation = ""
    red.state.done_timers = red.array()
    red.ui.remove_overlay("fidget-progress")
end

red.lifecycle("deactivate", M.deactivate)

red.state = M.initial_state()
