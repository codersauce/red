-- One typed unified-diff model feeds signs, workspace detail, hunk navigation,
-- and line/hunk selection. Raw text is retained so metadata and uncommon diff
-- lines round-trip without loss.
local red = require("red")
local util = red.util
local M = {}

function M.parse_patch(text)
    local prefix = red.array()
    local files = red.array()
    local header = red.array()
    local hunks = red.array()
    local hunk_header = ""
    local hunk_lines = red.array()
    local old = { start = 0, count = 0 }
    local new = { start = 0, count = 0 }
    local hunk_index = 0
    local in_file = false
    local index = 0
    for _, raw in ipairs(util.split(text, "\n")) do
        if index >= 12000 then
            break
        end
        if util.starts_with(raw, "diff --git ") then
            if hunk_header ~= "" then
                table.insert(hunks, {
                    header = hunk_header,
                    old = old,
                    new = new,
                    patch_index = hunk_index,
                    lines = hunk_lines,
                })
                hunk_header = ""
                hunk_lines = red.array()
            end
            if in_file then
                table.insert(files, { header = header, hunks = hunks })
                header = red.array()
                hunks = red.array()
            end
            in_file = true
            table.insert(header, raw)
        elseif util.starts_with(raw, "@@ ") then
            if hunk_header ~= "" then
                table.insert(hunks, {
                    header = hunk_header,
                    old = old,
                    new = new,
                    patch_index = hunk_index,
                    lines = hunk_lines,
                })
                hunk_lines = red.array()
            end
            if not in_file then
                in_file = true
                header = prefix
                prefix = red.array()
            end
            local ranges = M.hunk_ranges(raw)
            old = ranges[1]
            new = ranges[2]
            hunk_header = raw
            hunk_index = index
        elseif hunk_header ~= "" then
            table.insert(hunk_lines, { raw = raw, kind = M.line_kind(raw), patch_index = index })
        elseif in_file then
            table.insert(header, raw)
        else
            table.insert(prefix, raw)
        end
        index = index + 1
    end
    if hunk_header ~= "" then
        table.insert(hunks, {
            header = hunk_header,
            old = old,
            new = new,
            patch_index = hunk_index,
            lines = hunk_lines,
        })
    end
    if in_file then
        table.insert(files, { header = header, hunks = hunks })
    end
    return { prefix = prefix, files = files }
end

function M.hunk_ranges(header)
    local fields = util.words(header)
    if util.length(fields) < 3 then
        return { { start = 0, count = 0 }, { start = 0, count = 0 } }
    end
    return { M.parse_range(fields[2]), M.parse_range(fields[3]) }
end

function M.parse_range(field)
    local field = (util.strip_prefix(field, "-") or field)
    local field = (util.strip_prefix(field, "+") or field)
    local fields = util.split_once(field, ",")
    if util.present(fields) then
        return { start = M.parse_number(fields[1]), count = M.parse_number(fields[2]) }
    end
    return { start = M.parse_number(field), count = 1 }
end

function M.parse_number(value)
    local result = 0
    for character in value:gmatch(utf8.charpattern) do
        local digit = tonumber(character, 10)
        if util.present(digit) then
            result = math.max(
                -2147483648,
                math.min(
                    2147483647,
                    math.max(-2147483648, math.min(2147483647, result * 10)) + digit
                )
            )
        end
    end
    return result
end

function M.line_kind(raw)
    if util.starts_with(raw, "+") and not util.starts_with(raw, "+++") then
        return "added"
    end
    if util.starts_with(raw, "-") and not util.starts_with(raw, "---") then
        return "removed"
    end
    if util.starts_with(raw, " ") then
        return "context"
    end
    if util.starts_with(raw, "\\ No newline at end of file") then
        return "no_newline_marker"
    end
    return "metadata"
end

function M.sign_hunks(text, buffers)
    local patch = M.parse_patch(text)
    local result = red.array()
    for _, file in ipairs(patch.files) do
        if util.length(result) >= 1000 then
            break
        end
        if #file.header == 0 then
            goto continue_1
        end
        local buffer_index = M.buffer_for_header(file.header[1], buffers)
        if buffer_index < 0 then
            goto continue_1
        end
        for _, hunk in ipairs(file.hunks) do
            if util.length(result) >= 1000 then
                break
            end
            table.insert(result, {
                buffer_index = buffer_index,
                old_start = hunk.old.start,
                old_count = hunk.old.count,
                new_start = hunk.new.start,
                new_count = hunk.new.count,
            })
        end
        ::continue_1::
    end
    return result
end

function M.buffer_for_header(header, buffers)
    for _, buffer in ipairs(buffers) do
        local path = buffer.path
        if
            header == "diff --git " .. path .. " " .. path
            or header == 'diff --git "' .. path .. '" "' .. path .. '"'
        then
            return buffer.buffer_index
        end
    end
    for _, buffer in ipairs(buffers) do
        local path = buffer.path
        if util.ends_with(header, " " .. path) or util.ends_with(header, ' "' .. path .. '"') then
            return buffer.buffer_index
        end
    end
    return -1
end

function M.detail_document(text, path, section)
    local patch = M.parse_patch(text)
    local lines = red.array()
    local hunk_number = 0
    for _, raw in ipairs(patch.prefix) do
        if util.length(lines) >= 1000 then
            break
        end
        table.insert(lines, M.document_meta(raw, path, section, util.length(lines)))
    end
    for _, file in ipairs(patch.files) do
        for _, raw in ipairs(file.header) do
            if util.length(lines) >= 1000 then
                break
            end
            table.insert(lines, M.document_meta(raw, path, section, util.length(lines)))
        end
        for _, hunk in ipairs(file.hunks) do
            if util.length(lines) >= 1000 then
                break
            end
            hunk_number = hunk_number + 1
            local hunk_id = path .. ":" .. hunk_number
            local header_data = {
                path = path,
                section = section,
                patch_index = hunk.patch_index,
                hunk_id = hunk_id,
            }
            table.insert(lines, {
                id = hunk_id .. ":header",
                text = hunk.header,
                kind = "hunk",
                hunk_id = hunk_id,
                data = header_data,
            })
            local old_line = hunk.old.start
            local new_line = hunk.new.start
            for _, line in ipairs(hunk.lines) do
                if util.length(lines) >= 1000 then
                    break
                end
                local kind = "meta"
                local text = line.raw
                local old_value = nil
                local new_value = nil
                if line.kind == "added" then
                    kind = "added"
                    text = (util.strip_prefix(line.raw, "+") or line.raw)
                    new_value = new_line
                    new_line = math.max(-2147483648, math.min(2147483647, new_line + 1))
                elseif line.kind == "removed" then
                    kind = "removed"
                    text = (util.strip_prefix(line.raw, "-") or line.raw)
                    old_value = old_line
                    old_line = math.max(-2147483648, math.min(2147483647, old_line + 1))
                elseif line.kind == "context" then
                    kind = "context"
                    text = (util.strip_prefix(line.raw, " ") or line.raw)
                    old_value = old_line
                    new_value = new_line
                    old_line = math.max(-2147483648, math.min(2147483647, old_line + 1))
                    new_line = math.max(-2147483648, math.min(2147483647, new_line + 1))
                elseif line.kind == "no_newline_marker" then
                elseif line.kind == "metadata" then
                end
                table.insert(lines, {
                    id = path .. ":" .. line.patch_index,
                    text = text,
                    kind = kind,
                    old_line = old_value,
                    new_line = new_value,
                    hunk_id = hunk_id,
                    data = {
                        path = path,
                        section = section,
                        patch_index = line.patch_index,
                        hunk_id = hunk_id,
                    },
                })
            end
        end
    end
    local added = 0
    local removed = 0
    local in_hunk = false
    local raw_lines = util.split(text, "\n")
    for _, raw in ipairs(raw_lines) do
        if util.starts_with(raw, "diff --git ") then
            in_hunk = false
        elseif util.starts_with(raw, "@@ ") then
            in_hunk = true
        elseif in_hunk then
            if util.starts_with(raw, "+") then
                added = added + 1
            end
            if util.starts_with(raw, "-") then
                removed = removed + 1
            end
        end
    end
    local total = util.length(raw_lines)
    if util.ends_with(text, "\n") or text == "" then
        total = total - 1
    end
    return {
        path = path,
        lines = lines,
        added = added,
        removed = removed,
        total_lines = total,
        truncated = total > util.length(lines),
    }
end

function M.document_meta(raw, path, section, index)
    return {
        id = path .. ":meta:" .. index,
        text = raw,
        kind = "meta",
        data = { path = path, section = section, patch_index = index },
    }
end

function M.dashboard_hunk(text, path, selected_id)
    if selected_id == "" then
        return ""
    end
    local patch = M.parse_patch(text)
    local hunk_number = 0
    local output = patch.prefix
    for _, file in ipairs(patch.files) do
        for _, raw in ipairs(file.header) do
            table.insert(output, raw)
        end
        for _, hunk in ipairs(file.hunks) do
            hunk_number = hunk_number + 1
            if path .. ":" .. hunk_number == selected_id then
                table.insert(output, hunk.header)
                for _, line in ipairs(hunk.lines) do
                    table.insert(output, line.raw)
                end
                return table.concat(output, "\n")
            end
        end
    end
    return ""
end

function M.dashboard_range(text, start_index, end_index)
    local first = start_index
    local last = end_index
    if last < first then
        local swap = first
        first = last
        last = swap
    end
    local patch = M.parse_patch(text)
    local output = patch.prefix
    local found = false
    for _, file in ipairs(patch.files) do
        local selected = red.array()
        for _, hunk in ipairs(file.hunks) do
            local selection = M.dashboard_selected_hunk(hunk, first, last)
            if selection ~= "" then
                table.insert(selected, selection)
            end
        end
        if not (#selected == 0) then
            found = true
            for _, raw in ipairs(file.header) do
                table.insert(output, raw)
            end
            for _, hunk in ipairs(selected) do
                table.insert(output, hunk)
            end
        end
    end
    if not found then
        return ""
    end
    return table.concat(output, "\n")
end

function M.dashboard_selected_hunk(hunk, first, last)
    local output = red.array()
    local changed = false
    for _, line in ipairs(hunk.lines) do
        local selected = line.patch_index >= first and line.patch_index <= last
        if line.kind == "added" then
            if selected then
                table.insert(output, line.raw)
                changed = true
            end
        elseif line.kind == "removed" then
            if selected then
                table.insert(output, line.raw)
                changed = true
            else
                table.insert(output, " " .. (util.strip_prefix(line.raw, "-") or line.raw))
            end
        elseif line.kind == "context" then
            table.insert(output, line.raw)
        elseif line.kind == "no_newline_marker" then
            table.insert(output, line.raw)
        elseif line.kind == "metadata" then
            table.insert(output, line.raw)
        end
    end
    if not changed then
        return ""
    end
    return M.serialize_selected_hunk(hunk.old.start, hunk.new.start, output)
end

function M.hunk_starts(text)
    local patch = M.parse_patch(text)
    local starts = red.array()
    for _, file in ipairs(patch.files) do
        for _, hunk in ipairs(file.hunks) do
            table.insert(starts, math.max(-2147483648, math.min(2147483647, hunk.new.start - 1)))
        end
    end
    return starts
end

function M.editor_hunk(text, cursor_line)
    local patch = M.parse_patch(text)
    local output = patch.prefix
    for _, file in ipairs(patch.files) do
        for _, raw in ipairs(file.header) do
            table.insert(output, raw)
        end
        for _, hunk in ipairs(file.hunks) do
            local start = math.max(-2147483648, math.min(2147483647, hunk.new.start - 1))
            local end_ = math.max(
                -2147483648,
                math.min(
                    2147483647,
                    start + math.max(-2147483648, math.min(2147483647, hunk.new.count - 1))
                )
            )
            if cursor_line >= start and cursor_line <= end_ then
                table.insert(output, hunk.header)
                for _, line in ipairs(hunk.lines) do
                    table.insert(output, line.raw)
                end
                return table.concat(output, "\n")
            end
        end
    end
    return ""
end

function M.editor_range(text, start_line, end_line)
    local patch = M.parse_patch(text)
    local output = patch.prefix
    local found = false
    for _, file in ipairs(patch.files) do
        local selected = red.array()
        for _, hunk in ipairs(file.hunks) do
            local result = M.editor_selected_hunk(hunk, start_line, end_line)
            if result ~= "" then
                table.insert(selected, result)
            end
        end
        if not (#selected == 0) then
            found = true
            for _, raw in ipairs(file.header) do
                table.insert(output, raw)
            end
            for _, hunk in ipairs(selected) do
                table.insert(output, hunk)
            end
        end
    end
    if not found then
        return ""
    end
    return table.concat(output, "\n")
end

function M.editor_selected_hunk(hunk, start_line, end_line)
    local output = red.array()
    local new_line = math.max(-2147483648, math.min(2147483647, hunk.new.start - 1))
    local lines = hunk.lines
    local index = 0
    while index < util.length(lines) do
        local current = lines[index + 1]
        local is_change = false
        if current.kind == "added" then
            is_change = true
        elseif current.kind == "removed" then
            is_change = true
        elseif current.kind == "context" then
        elseif current.kind == "no_newline_marker" then
        elseif current.kind == "metadata" then
        end
        if not is_change then
            table.insert(output, current.raw)
            if util.starts_with(current.raw, " ") then
                new_line = math.max(-2147483648, math.min(2147483647, new_line + 1))
            end
            index = index + 1
            goto continue_1
        end
        local removed = red.array()
        while index < util.length(lines) and util.starts_with(lines[index + 1].raw, "-") do
            table.insert(removed, lines[index + 1].raw)
            index = index + 1
        end
        local addition_start = new_line
        local added = red.array()
        while index < util.length(lines) and util.starts_with(lines[index + 1].raw, "+") do
            table.insert(added, lines[index + 1].raw)
            new_line = math.max(-2147483648, math.min(2147483647, new_line + 1))
            index = index + 1
        end
        local addition_end = addition_start
        if not (#added == 0) then
            addition_end = math.max(
                -2147483648,
                math.min(
                    2147483647,
                    addition_start
                        + math.max(-2147483648, math.min(2147483647, util.length(added) - 1))
                )
            )
        end
        local selected = addition_start >= start_line
            and addition_start <= math.max(-2147483648, math.min(2147483647, end_line + 1))
        if not (#added == 0) then
            selected = addition_start <= end_line and addition_end >= start_line
        end
        if selected then
            for _, raw in ipairs(removed) do
                table.insert(output, raw)
            end
            for _, raw in ipairs(added) do
                table.insert(output, raw)
            end
        else
            for _, raw in ipairs(removed) do
                table.insert(output, " " .. (util.strip_prefix(raw, "-") or raw))
            end
        end
        ::continue_1::
    end
    return M.serialize_selected_hunk(hunk.old.start, hunk.new.start, output)
end

function M.serialize_selected_hunk(old_start, new_start, lines)
    local old_count = 0
    local new_count = 0
    local changed = false
    for _, raw in ipairs(lines) do
        if util.starts_with(raw, "+") then
            new_count = new_count + 1
            changed = true
        elseif util.starts_with(raw, "-") then
            old_count = old_count + 1
            changed = true
        elseif util.starts_with(raw, " ") then
            old_count = old_count + 1
            new_count = new_count + 1
        end
    end
    if not changed then
        return ""
    end
    local output = {
        "@@ -" .. old_start .. "," .. old_count .. " +" .. new_start .. "," .. new_count .. " @@",
    }
    for _, raw in ipairs(lines) do
        table.insert(output, raw)
    end
    return table.concat(output, "\n")
end

function M.normalize_unsaved(text, path)
    local patch = M.parse_patch(text)
    local output = patch.prefix
    for _, file in ipairs(patch.files) do
        for _, raw in ipairs(file.header) do
            if util.starts_with(raw, "diff --git ") then
                table.insert(output, "diff --git a/" .. path .. " b/" .. path)
            elseif util.starts_with(raw, "--- ") then
                table.insert(output, "--- a/" .. path)
            elseif util.starts_with(raw, "+++ ") then
                table.insert(output, "+++ b/" .. path)
            else
                table.insert(output, raw)
            end
        end
        for _, hunk in ipairs(file.hunks) do
            table.insert(output, hunk.header)
            for _, line in ipairs(hunk.lines) do
                table.insert(output, line.raw)
            end
        end
    end
    return table.concat(output, "\n")
end

function M.preview_document(text, path, section)
    local summary = red.diff.preview(text)
    local document = M.detail_document(summary.text, path, section)
    document.added = summary.added
    document.removed = summary.removed
    document.total_lines = summary.total_lines
    document.truncated = summary.truncated
    return document
end

return M
