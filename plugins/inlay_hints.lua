-- Debounced LSP inlay hints rendered as line decorations.
--
-- Viewport, editor-info, and response snapshots must refer to the same requested state
-- before rendering. Request IDs reject stale LSP results, and deactivation cancels the
-- pending timeout and clears the decoration namespace.
local red = require("red")
local util = red.util
local M = {}

function M.initial_state()
    return {
        timer = "",
        info_loaded = false,
        hints_loaded = false,
        generation = 0,
        hints_request = 0,
        retry_count = 0,
        parameter_hints = false,
    }
end

function M.initialize_hints()
    M.refresh()
end

red.lifecycle("activate", M.initialize_hints)

function M.config_loaded(_, event)
    local options = event.value.plugin_config.inlay_hints
    if util.present(options) then
        red.state.parameter_hints = util.boolean(options.parameter_hints)
        M.refresh()
    end
end

red.configure(M.config_loaded)

function M.schedule_refresh(_, event)
    local timer = util.text(red.state.timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.retry_count = 0
    red.state.timer = red.time.set_timeout(120)
end

red.on("buffer:changed", M.schedule_refresh)
red.on("file:opened", M.schedule_refresh)
red.on("viewport:changed", M.schedule_refresh)
red.on("theme:changed", M.schedule_refresh)

function M.timeout_callback(_, event)
    if event.timer_id ~= red.state.timer then
        return
    end
    red.state.timer = ""
    M.refresh()
end

red.on("timeout:callback", M.timeout_callback)

function M.refresh()
    local generation = util.integer(red.state.generation) + 1
    red.state.generation = generation
    red.state.info_loaded = false
    red.state.hints_loaded = false
    local layout = red.snapshot.viewport()
    M.layout_loaded(layout)
end

function M.layout_loaded(layout)
    if #layout.rows == 0 then
        red.ui.clear_decorations("inlay-hints")
        return
    end
    red.state.layout = layout
    local start_line = layout.rows[1].line
    local end_line = start_line
    for _, row in ipairs(layout.rows) do
        if row.line < start_line then
            start_line = row.line
        end
        if row.line > end_line then
            end_line = row.line
        end
    end
    local hints_id = red.lsp.inlay_hints({
        start = { line = start_line, character = 0 },
        ["end"] = { line = end_line + 1, character = 0 },
    }, M.hints_loaded)
    red.state.hints_request = hints_id
    local info = red.snapshot.info()
    M.info_loaded(info)
end

function M.info_loaded(info)
    red.state.info = info
    red.state.info_loaded = true
    M.render_if_ready()
end

function M.hints_loaded(result, request_id)
    if request_id ~= util.integer(red.state.hints_request, -2) then
        return
    end
    red.state.hints = result
    red.state.hints_loaded = true
    M.render_if_ready()
end

function M.render_if_ready()
    if not red.state.info_loaded or not red.state.hints_loaded then
        return
    end
    local result = red.state.hints
    if not util.present(result) then
        return
    end
    if not util.boolean(result.ok) then
        red.ui.clear_decorations("inlay-hints")
        M.schedule_retry()
        return
    end
    red.state.retry_count = 0
    local layout = red.state.layout
    if not util.present(layout) then
        return
    end
    local info = red.state.info
    if not util.present(info) then
        return
    end
    local hints_by_line = M.group_hints_by_line(result.hints, layout.rows)
    local seen = red.array()
    local decorations = red.array()
    local row_index = 0
    while row_index < #layout.rows and row_index < 64 do
        local row = layout.rows[row_index + 1]
        if util.contains(seen, row.line) then
            row_index = row_index + 1
            goto continue_1
        end
        table.insert(seen, row.line)
        local text = M.line_hint_text(M.hints_for_line(hints_by_line, row.line))
        if text == "" then
            row_index = row_index + 1
            goto continue_1
        end
        table.insert(decorations, {
            buffer_index = layout.buffer_index,
            line = row.line,
            anchor = "eol",
            column = 0,
            text = " " .. text,
            style = M.hint_style(info),
            priority = 1001,
        })
        row_index = row_index + 1
        ::continue_1::
    end
    if red.state.last_decorations ~= decorations then
        red.state.last_decorations = decorations
        red.ui.set_decorations("inlay-hints", decorations)
    end
end

function M.schedule_retry()
    local retry_count = util.integer(red.state.retry_count)
    if retry_count >= 8 then
        return
    end
    local timer = util.text(red.state.timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.retry_count = retry_count + 1
    red.state.timer = red.time.set_timeout(500)
end

function M.group_hints_by_line(hints, rows)
    -- Bound both visible rows and hints per line before the insertion sort below.
    local grouped = red.array()
    local row_index = 0
    while row_index < #rows and #grouped < 64 do
        local line = rows[row_index + 1].line
        local found = false
        for _, group in ipairs(grouped) do
            if group.line == line then
                found = true
            end
        end
        if not found then
            table.insert(grouped, { line = line, hints = red.array() })
        end
        row_index = row_index + 1
    end
    local index = 0
    while index < #hints and index < 256 do
        local hint = hints[index + 1]
        local line = util.integer(hint.position.line, -1)
        local updated = red.array()
        for _, group in ipairs(grouped) do
            if group.line == line then
                if #group.hints < 24 then
                    table.insert(group.hints, hint)
                end
            end
            table.insert(updated, group)
        end
        grouped = updated
        index = index + 1
    end
    return grouped
end

function M.hints_for_line(grouped, line)
    for _, group in ipairs(grouped) do
        if group.line == line then
            return group.hints
        end
    end
    return red.array()
end

function M.line_hint_text(hints)
    local type_hints = red.array()
    local parameter_hints = red.array()
    for _, hint in ipairs(M.sorted_line_hints(hints)) do
        local text = red.text.trim(M.label_text(hint.label))
        if util.integer(hint.kind) == 1 then
            if util.starts_with(text, ":") then
                text = red.text.trim(util.slice(text, 1))
            end
            if text ~= "" then
                table.insert(type_hints, text)
            end
        elseif util.integer(hint.kind) == 2 and red.state.parameter_hints then
            if util.ends_with(text, ":") then
                text = util.slice(text, 0, util.length(text) - 1)
            end
            if text ~= "" then
                table.insert(parameter_hints, text)
            end
        end
    end
    if #type_hints == 0 and #parameter_hints == 0 then
        return ""
    end
    local result = ""
    if #parameter_hints > 0 then
        result = "<- (" .. M.join_text(parameter_hints, ",") .. ")"
    end
    if #type_hints > 0 then
        if result ~= "" then
            result = result .. " "
        end
        result = result .. "=> " .. M.join_text(type_hints, ",")
    end
    return result
end

function M.sorted_line_hints(hints)
    local sorted = red.array()
    for _, hint in ipairs(hints) do
        local inserted = false
        local next = red.array()
        for _, current in ipairs(sorted) do
            if
                not inserted
                and util.integer(hint.position.character)
                    < util.integer(current.position.character)
            then
                table.insert(next, hint)
                inserted = true
            end
            table.insert(next, current)
        end
        if not inserted then
            table.insert(next, hint)
        end
        sorted = next
    end
    return sorted
end

function M.label_text(label)
    local text = util.text(label)
    if text ~= "" then
        return text
    end
    text = ""
    for _, part in ipairs(label) do
        text = text .. util.text(part.value)
    end
    return text
end

function M.join_text(values, separator)
    local joined = ""
    for _, value in ipairs(values) do
        if joined ~= "" then
            joined = joined .. separator
        end
        joined = joined .. util.text(value)
    end
    return joined
end

function M.hint_style(info)
    local fg = info.theme.colors["editorInlayHint.typeForeground"]
    if not util.present(fg) then
        fg = info.theme.colors["editorInlayHint.foreground"]
    end
    if not util.present(fg) then
        fg = info.theme.gutter_style.fg
    end
    if not util.present(fg) then
        fg = { Rgb = { r = 108, g = 112, b = 134 } }
    end
    local bg = info.theme.colors["editor.background"]
    if not util.present(bg) then
        bg = info.theme.style.bg
    end
    if not util.present(bg) then
        bg = { Rgb = { r = 0, g = 0, b = 0 } }
    end
    return { fg = red.color.blend(fg, bg, 0.42), bg = red.json.null, bold = false, italic = true }
end

function M.deactivate()
    local timer = util.text(red.state.timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.timer = ""
    red.state.last_decorations = nil
    red.ui.clear_decorations("inlay-hints")
end

red.lifecycle("deactivate", M.deactivate)

red.state = M.initial_state()
