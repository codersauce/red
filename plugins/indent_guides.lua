-- Viewport-scoped indentation and active-scope decorations.
--
-- The plugin consumes the editor's width-aware viewport snapshot, measures indentation
-- in display columns, and replaces one namespace per refresh. It does not infer cursor
-- coordinates from UTF-8 bytes, and deactivate clears every guide atomically.
local red = require("red")
local util = red.util
local M = {}

function M.initial_state()
    return { layout_key = "", first_line = -1, last_line = -1 }
end

function M.initialize_guides()
    M.refresh {}
end

red.lifecycle("activate", M.initialize_guides)

function M.refresh(event)
    local layout = red.snapshot.viewport()
    local indentation_key = util.text(layout.indentation_key)
    if indentation_key == "" then
        indentation_key = util.integer(layout.revision, -1) .. ""
    end
    local key = util.integer(layout.buffer_index, -1)
        .. ":"
        .. indentation_key
        .. ":"
        .. util.integer(layout.vtop, -1)
        .. ":"
        .. util.integer(layout.width, -1)
        .. ":"
        .. util.integer(layout.height, -1)
        .. ":"
        .. util.integer(layout.indentation.shift_width, -1)
        .. ":"
        .. util.integer(layout.indentation.tab_width, -1)
    if layout.indentation.shift_stops then
        key = key .. ":" .. table.concat(layout.indentation.shift_stops, ",")
    end
    local cached = util.copy(red.state)
    local line = util.integer(layout.cursor.y)
    if key == cached.layout_key and line >= cached.first_line and line <= cached.last_line then
        return
    end
    M.render(layout, red.snapshot.info(), key)
end

red.on("editor:ready", function(_, event)
    return M.refresh(event)
end)
red.on("editor:state_restored", function(_, event)
    return M.refresh(event)
end)
red.on("buffer:changed", function(_, event)
    return M.refresh(event)
end)
red.on("cursor:moved", function(_, event)
    -- The scope stays the same within a line. Edits and viewport
    -- changes have their own notifications, including horizontal scrolling.
    if type(event.from) == "table" and type(event.y) == "number" and event.from.y == event.y then
        return
    end
    return M.refresh(event)
end)
red.on("viewport:changed", function(_, event)
    return M.refresh(event)
end)
red.on("mode:changed", function(_, event)
    return M.refresh(event)
end)

function M.refresh_theme(_, event)
    red.state.layout_key = ""
    M.refresh(event)
end

red.on("theme:changed", M.refresh_theme)

function M.deactivate()
    red.ui.clear_decorations("indent-guides")
end

red.lifecycle("deactivate", M.deactivate)

-- Find the two stops enclosing a display column. The last interval repeats.
local function interval(stops, column)
    local last = stops[#stops]
    if column >= last then
        local width = last - (stops[#stops - 1] or 0)
        local left = column - (column - last) % width
        return left, left + width
    end
    local first, limit = 1, #stops
    while first < limit do
        local middle = (first + limit) // 2
        if stops[middle] <= column then
            first = middle + 1
        else
            limit = middle
        end
    end
    return stops[first - 1] or 0, stops[first]
end

function M.render(layout, info, key)
    local shift_width = M.positive_or(util.integer(layout.indentation.shift_width, 4), 4)
    local stops = layout.indentation.shift_stops or { shift_width }
    local tab_width =
        M.positive_or(util.integer(layout.indentation.tab_width, shift_width), shift_width)
    local buffer_index = util.integer(layout.buffer_index)
    local rows = M.measured_rows(layout.rows, tab_width)
    local cursor_line = util.integer(layout.cursor.y)
    local index = 0
    while index < #rows and rows[index + 1].line ~= cursor_line do
        index = index + 1
    end
    local scope = M.active_scope(cursor_line, index, rows, stops)
    -- Adjacent rows at the same indentation level have the same active scope.
    -- A gap or a nested level must still trigger a fresh decoration set.
    local first = index
    local last = index
    if index < #rows then
        local level = interval(stops, rows[index + 1].width)
        while
            first > 0
            and rows[first].line == rows[first + 1].line - 1
            and interval(stops, rows[first].width) == level
        do
            first = first - 1
        end
        while
            last + 1 < #rows
            and rows[last + 2].line == rows[last + 1].line + 1
            and interval(stops, rows[last + 2].width) == level
        do
            last = last + 1
        end
    end
    red.state.layout_key = key
    red.state.first_line = cursor_line - (index - first)
    red.state.last_line = cursor_line + last - index
    local decorations = red.array()
    local guide = utf8.char(9474)
    local guide_style = M.indent_style(info)
    local active_guide_style = M.scope_style(info)
    local i = 0
    while i < #rows do
        local row = rows[i + 1]
        if row.width >= stops[1] then
            table.insert(
                decorations,
                M.indent_decoration(
                    buffer_index,
                    row.line,
                    M.guide_text(row.width, stops, guide),
                    guide_style
                )
            )
            if
                scope.active
                and row.line >= scope.start
                and row.line <= scope["end"]
                and row.width > scope.column
            then
                table.insert(
                    decorations,
                    M.scope_decoration(
                        buffer_index,
                        row.line,
                        scope.column,
                        guide,
                        active_guide_style
                    )
                )
            end
        end
        i = i + 1
    end
    red.ui.set_decorations("indent-guides", decorations)
end

function M.measured_rows(source, tab_width)
    local rows = red.array()
    local blanks = red.array()
    local previous = -1
    local count = 0
    local i = 0
    while i < #source and count < 500 do
        local row = source[i + 1]
        i = i + 1
        if not util.boolean(row.first_segment, true) then
            goto continue_1
        end
        count = count + 1
        local line = util.integer(row.line)
        local text = util.text(row.text)
        if M.is_blank(text) then
            table.insert(blanks, line)
            goto continue_1
        end
        local width = util.integer(row.indent_width, -1)
        if width < 0 then
            width = M.leading_indent_width(text, tab_width)
        end
        if #blanks > 0 then
            local inferred = width
            if previous >= 0 then
                inferred = M.min_int(previous, width)
            end
            rows = M.append_blank_rows(rows, blanks, inferred)
            blanks = red.array()
        end
        table.insert(rows, { line = line, width = width })
        previous = width
        ::continue_1::
    end
    if #blanks > 0 then
        local trailing = previous
        if trailing < 0 then
            trailing = 0
        end
        rows = M.append_blank_rows(rows, blanks, trailing)
    end
    return rows
end

function M.append_blank_rows(rows, blanks, width)
    local result = rows
    local i = 0
    while i < #blanks do
        table.insert(result, { line = blanks[i + 1], width = width })
        i = i + 1
    end
    return result
end

function M.active_scope(cursor_line, cursor_index, rows, stops)
    if cursor_index >= #rows then
        return { active = false, column = 0, start = 0, ["end"] = 0 }
    end
    local current_indent = rows[cursor_index + 1].width
    local level = interval(stops, current_indent)
    if level == 0 then
        return { active = false, column = 0, start = 0, ["end"] = 0 }
    end
    local start = cursor_line
    local expected_line = cursor_line - 1
    local index = cursor_index - 1
    while index >= 0 do
        local row = rows[index + 1]
        if row.line ~= expected_line or row.width < level then
            break
        end
        start = row.line
        expected_line = expected_line - 1
        index = index - 1
    end
    local end_ = cursor_line
    expected_line = cursor_line + 1
    index = cursor_index + 1
    while index < #rows do
        local row = rows[index + 1]
        if row.line ~= expected_line or row.width < level then
            break
        end
        end_ = row.line
        expected_line = expected_line + 1
        index = index + 1
    end
    local column = interval(stops, level - 1)
    return { active = true, column = column, start = start, ["end"] = end_ }
end

function M.leading_indent_width(line, tab_width)
    local width = 0
    local i = 0
    local tab = utf8.char(9)
    while i < util.length(line) do
        local character = util.char_at(line, i)
        if character == " " then
            width = width + 1
        elseif character == tab then
            width = width + M.positive_or(tab_width, 1) - width % M.positive_or(tab_width, 1)
        elseif red.text.is_whitespace(character) then
            width = width + 1
        else
            return width
        end
        i = i + 1
    end
    return width
end

function M.guide_text(indent_width, stops, guide)
    local parts = {}
    local column = 0
    while column < indent_width do
        local _, next_stop = interval(stops, column)
        local width = math.min(next_stop, indent_width) - column
        parts[#parts + 1] = guide .. string.rep(" ", width - 1)
        column = next_stop
    end
    return table.concat(parts)
end

function M.is_blank(text)
    return red.text.trim(text) == ""
end

function M.positive_or(value, fallback)
    if value > 0 then
        return value
    end
    if fallback > 0 then
        return fallback
    end
    return 1
end

function M.min_int(left, right)
    if left < right then
        return left
    end
    return right
end

function M.indent_decoration(buffer_index, line, text, style)
    return {
        buffer_index = buffer_index,
        anchor = "column",
        line = line,
        column = 0,
        text = text,
        style = style,
        priority = 1,
        repeat_linebreak = true,
        only_whitespace = true,
    }
end

function M.scope_decoration(buffer_index, line, column, text, style)
    return {
        buffer_index = buffer_index,
        anchor = "column",
        line = line,
        column = column,
        text = text,
        style = style,
        priority = 1024,
        repeat_linebreak = true,
        only_whitespace = true,
    }
end

function M.indent_style(info)
    local fg = info.theme.colors["editorIndentGuide.background"]
    if not util.present(fg) then
        fg = info.theme.colors["tree.inactiveIndentGuidesStroke"]
    end
    if not util.present(fg) then
        fg = info.theme.gutter_style.fg
    end
    if not util.present(fg) then
        fg = red.color.blend(M.theme_foreground(info), M.theme_background(info), 0.35)
    end
    return { fg = fg, bg = red.json.null, bold = false, italic = false }
end

function M.scope_style(info)
    local fg = info.theme.colors["editorIndentGuide.activeBackground"]
    if not util.present(fg) then
        fg = info.theme.colors["tree.indentGuidesStroke"]
    end
    if not util.present(fg) then
        fg = info.theme.colors["editorLineNumber.activeForeground"]
    end
    if not util.present(fg) then
        fg = red.color.blend(M.theme_foreground(info), M.theme_background(info), 0.65)
    end
    return { fg = fg, bg = red.json.null, bold = true, italic = false }
end

function M.theme_foreground(info)
    local color = info.theme.colors["editor.foreground"]
    if util.present(color) then
        return color
    end
    if util.present(info.theme.style.fg) then
        return info.theme.style.fg
    end
    return { Rgb = { r = 255, g = 255, b = 255 } }
end

function M.theme_background(info)
    local color = info.theme.colors["editor.background"]
    if util.present(color) then
        return color
    end
    if util.present(info.theme.style.bg) then
        return info.theme.style.bg
    end
    return { Rgb = { r = 0, g = 0, b = 0 } }
end

red.state = M.initial_state()
