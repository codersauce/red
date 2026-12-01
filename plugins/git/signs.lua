local red = require("red")
local util = red.util
local git_commands = require("commands")
local git_patch = require("patch")
local git_status = require("status")
local M = require("controller")

function M.sign_windows_loaded(result)
    for _, job in ipairs(red.state.sign_jobs) do
        local process_id = util.text(job.id)
        if process_id ~= "" then
            red.process.kill(process_id)
        end
    end
    red.state.signs = red.array()
    red.state.sign_jobs = red.array()
    local buffers = red.array()
    local seen = red.array()
    for _, window in ipairs(result.windows) do
        if #buffers >= 8 then
            break
        end
        local path = util.text(window.buffer_path)
        local buffer_index = util.integer(window.buffer_index, -1)
        local key = path .. ":" .. buffer_index
        if path == "" or buffer_index < 0 or util.contains(seen, key) then
            goto continue_1
        end
        table.insert(seen, key)
        table.insert(buffers, { path = M.sign_repository_path(path), buffer_index = buffer_index })
        ::continue_1::
    end
    if #buffers > 0 then
        M.spawn_sign_diff(buffers, false)
        M.spawn_sign_diff(buffers, true)
    end
end

function M.detect_operation()
    for _, job in ipairs(red.state.operation_jobs) do
        red.process.kill(job.id)
    end
    red.state.operation_jobs = red.array()
    red.state.operation_candidate = ""
    M.spawn_operation_check("merge", { "rev-parse", "-q", "--verify", "MERGE_HEAD" })
    M.spawn_operation_check("cherry-pick", { "rev-parse", "-q", "--verify", "CHERRY_PICK_HEAD" })
    M.spawn_operation_check("revert", { "rev-parse", "-q", "--verify", "REVERT_HEAD" })
    M.spawn_operation_check("rebase", { "rebase", "--show-current-patch" })
end

function M.spawn_operation_check(kind, args)
    local process_id =
        red.process.spawn { command = M.program, args = args, cwd = util.text(red.state.root, ".") }
    red.state.operation_jobs =
        util.append(red.state.operation_jobs, { id = process_id, kind = kind })
    red.on("process:" .. process_id, function(_, event)
        M.operation_check_event(event)
    end)
end

function M.operation_check_event(event)
    if util.kind(event) ~= "exit" then
        return
    end
    local process_id = event.process_id
    local code = event.code
    local plugin_name = event.plugin_name
    local remaining = red.array()
    local kind = ""
    for _, job in ipairs(red.state.operation_jobs) do
        if job.id == process_id then
            kind = util.text(job.kind)
        else
            table.insert(remaining, job)
        end
    end
    if kind == "" then
        return
    end
    red.state.operation_jobs = remaining
    local exit_code = 1
    if util.present(code) then
        local value = code
        exit_code = value
    end
    if exit_code == 0 then
        local candidate = util.text(red.state.operation_candidate)
        if candidate == "" or M.operation_rank(kind) < M.operation_rank(candidate) then
            red.state.operation_candidate = kind
        end
    end
    if #remaining == 0 then
        local operation = util.text(red.state.operation_candidate)
        if operation ~= util.text(red.state.operation) then
            red.state.operation = operation
            M.render_dashboard()
        end
    end
end

function M.operation_rank(kind)
    if kind == "merge" then
        return 0
    end
    if kind == "cherry-pick" then
        return 1
    end
    if kind == "revert" then
        return 2
    end
    return 3
end

function M.spawn_sign_diff(buffers, staged)
    local paths = red.array()
    for _, buffer in ipairs(buffers) do
        table.insert(paths, buffer.path)
    end
    local process_id = red.process.spawn {
        command = M.program,
        args = git_commands.sign_diff_args(staged, paths),
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.state.sign_jobs =
        util.append(red.state.sign_jobs, { id = process_id, buffers = buffers, staged = staged })
    red.on("process:" .. process_id, function(_, event)
        M.sign_diff_event(event)
    end)
end

function M.sign_diff_event(event)
    if util.kind(event) ~= "stdout" then
        return
    end
    local process_id = event.process_id
    local line = event.line
    local plugin_name = event.plugin_name
    for _, job in ipairs(red.state.sign_jobs) do
        if job.id == process_id then
            local signs = M.signs_from_multi_patch(line, job.buffers, util.boolean(job.staged))
            local all_signs = red.state.signs
            for _, sign in ipairs(signs) do
                if #all_signs >= 400 then
                    break
                end
                table.insert(all_signs, sign)
            end
            red.state.signs = all_signs
            red.ui.set_gutter_signs("git-signs", all_signs)
            return
        end
    end
end

function M.signs_from_multi_patch(patch, buffers, staged)
    local hunks = git_patch.sign_hunks(patch, buffers)
    return M.signs_from_hunks(hunks, staged)
end

function M.sign_repository_path(path)
    local selected_path = ""
    local state = red.state.state
    for _, section in ipairs { "conflicted", "staged", "unstaged", "untracked" } do
        for _, entry in ipairs(M.section_entries(state, section)) do
            local candidate = util.text(entry.path)
            if
                candidate ~= ""
                and (path == candidate or util.ends_with(path, "/" .. candidate))
                and util.length(candidate) > util.length(selected_path)
            then
                selected_path = candidate
            end
        end
    end
    if selected_path ~= "" then
        return selected_path
    end
    return M.repository_path(path)
end

function M.signs_from_hunks(hunks, staged)
    local signs = red.array()
    local appearances = M.sign_appearances(staged)
    local current_buffer = -1
    local buffer_signs = 0
    local index = 0
    while index < #hunks and #signs < 400 do
        local hunk = hunks[index + 1]
        if hunk.buffer_index ~= current_buffer then
            current_buffer = hunk.buffer_index
            buffer_signs = 0
        end
        if buffer_signs >= 200 then
            index = index + 1
            goto continue_1
        end
        local previous = nil
        local next = nil
        if index > 0 and hunks[index].buffer_index == current_buffer then
            previous = hunks[index]
        end
        if index + 1 < #hunks and hunks[index + 2].buffer_index == current_buffer then
            next = hunks[index + 2]
        end
        local previous_touches_hunk = false
        local previous_starts_at_zero = false
        if util.present(previous) then
            local previous_hunk = previous
            previous_touches_hunk = M.hunk_change_end(previous_hunk) == hunk.new_start
            previous_starts_at_zero = previous_hunk.new_start == 0
        end
        local next_follows_hunk = false
        if util.present(next) then
            local next_hunk = next
            next_follows_hunk = next_hunk.new_start == hunk.new_start + 1
        end
        local kind = M.hunk_kind(hunk)
        local change_end = M.hunk_change_end(hunk)
        local topdelete = kind == "delete"
            and (hunk.new_start == 0 or previous_touches_hunk)
            and not next_follows_hunk
        local line = hunk.new_start
        while line <= change_end and buffer_signs < 200 and #signs < 400 do
            local sign_kind = kind
            local changedelete = kind == "change"
                and (
                    hunk.old_count > hunk.new_count and line == change_end
                    or previous_starts_at_zero
                )
            if topdelete then
                sign_kind = "topdelete"
            elseif changedelete then
                sign_kind = "changedelete"
            end
            local one_based = line
            if topdelete then
                one_based = one_based + 1
            end
            table.insert(
                signs,
                M.git_sign(current_buffer, one_based - 1, sign_kind, staged, appearances)
            )
            buffer_signs = buffer_signs + 1
            line = line + 1
        end
        if kind == "change" and hunk.new_count > hunk.old_count then
            line = change_end + 1
            while line < hunk.new_start + hunk.new_count and buffer_signs < 200 and #signs < 400 do
                table.insert(
                    signs,
                    M.git_sign(current_buffer, line - 1, "add", staged, appearances)
                )
                buffer_signs = buffer_signs + 1
                line = line + 1
            end
        end
        index = index + 1
        ::continue_1::
    end
    return signs
end

function M.hunk_kind(hunk)
    if hunk.old_count == 0 then
        return "add"
    end
    if hunk.new_count == 0 then
        return "delete"
    end
    return "change"
end

function M.hunk_change_end(hunk)
    local kind = M.hunk_kind(hunk)
    if kind == "delete" then
        return hunk.new_start
    end
    if kind == "add" then
        return hunk.new_start + hunk.new_count - 1
    end
    local count = hunk.new_count
    if hunk.old_count < count then
        count = hunk.old_count
    end
    return hunk.new_start + count - 1
end

function M.git_sign(buffer_index, line, kind, staged, appearances)
    local safe_line = line
    if safe_line < 0 then
        safe_line = 0
    end
    local appearance = M.sign_appearance(appearances, kind)
    return {
        buffer_index = buffer_index,
        line = safe_line,
        text = appearance.text,
        priority = M.staged_priority(staged),
        style = appearance.style,
    }
end

function M.sign_appearance(appearances, kind)
    if kind == "add" then
        return appearances.add
    end
    if kind == "change" then
        return appearances.change
    end
    if kind == "delete" then
        return appearances.delete
    end
    if kind == "topdelete" then
        return appearances.topdelete
    end
    return appearances.changedelete
end

function M.sign_appearances(staged)
    return {
        add = { text = M.sign_glyph("add", staged), style = M.sign_style("add", staged) },
        change = { text = M.sign_glyph("change", staged), style = M.sign_style("change", staged) },
        delete = { text = M.sign_glyph("delete", staged), style = M.sign_style("delete", staged) },
        topdelete = {
            text = M.sign_glyph("topdelete", staged),
            style = M.sign_style("topdelete", staged),
        },
        changedelete = {
            text = M.sign_glyph("changedelete", staged),
            style = M.sign_style("changedelete", staged),
        },
    }
end

function M.sign_glyph(kind, staged)
    local glyphs = red.state.sign_glyphs
    if staged then
        glyphs = red.state.staged_sign_glyphs
    end
    local glyph = M.configured_sign_glyph(glyphs, kind)
    if glyph == "" then
        return "~"
    end
    return glyph
end

function M.staged_priority(staged)
    if staged then
        return 5
    end
    return 10
end

function M.sign_style(kind, staged)
    local style = M.normal_style()
    local info = red.state.info
    if not util.present(info) then
        return style
    end
    local colors = info.theme.colors
    if not util.present(colors) then
        return style
    end
    local color = colors["gitDecoration.modifiedResourceForeground"]
    if not util.present(color) then
        color = colors["editorGutter.modifiedBackground"]
    end
    if kind == "add" then
        color = colors["gitDecoration.addedResourceForeground"]
        if not util.present(color) then
            color = colors["editorGutter.addedBackground"]
        end
    elseif kind == "delete" or kind == "topdelete" or kind == "changedelete" then
        color = colors["gitDecoration.deletedResourceForeground"]
        if not util.present(color) then
            color = colors["editorGutter.deletedBackground"]
        end
    end
    if util.present(color) then
        style.fg = color
    end
    if staged and util.present(style.fg) then
        local background = colors["editor.background"]
        if not util.present(background) then
            background = info.theme.style.bg
        end
        if util.present(background) then
            style.fg = red.color.blend(style.fg, background, 0.5)
        end
    end
    return style
end

function M.parse_status(output)
    return git_status.parse_status(output)
end

return M
