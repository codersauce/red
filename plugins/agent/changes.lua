-- Private receipts from the editor. Provider messages cannot create links.
local red = require("red")
local util = red.util
local M = require("controller")

function M.file_changes(_, event)
    if not M.is_current_session(event.session_id) or M.is_stale_turn(event.turn_id) then
        return
    end
    -- Earlier rejected edits remain inspectable. A later receipt for the
    -- same path replaces their warning. A failure *after* this receipt or
    -- on a different file still appears as an issue.
    local accepted = {}
    for _, change in ipairs(event.changes) do
        accepted[change.path] = true
        if not util.starts_with(change.label, "…") then
            accepted[change.label] = true
            accepted["./" .. change.label] = true
        end
    end
    local rows = red.state.activity_rows
    for _, row in ipairs(rows) do
        if row.kind == "edit" and row.status == "failed" then
            local title = row.full_title
            if
                (util.starts_with(title, "Editing ") or util.starts_with(title, "Blocked "))
                and accepted[util.slice(title, 8)]
            then
                row.retried = true
            end
        end
    end
    red.state.activity_rows = rows
    local id = M.ensure_activity_block()
    M.remember_activity(id, red.state.activity_rows)
    local history = red.state.activity_history
    local entry = history[#history]
    local files = entry.changes or red.array()
    local by_path = {}
    for _, file in ipairs(files) do
        by_path[file.path] = file
    end
    for _, change in ipairs(event.changes) do
        local file = by_path[change.path]
        if file then
            -- Counts describe applied edits. Only the latest edit's locations
            -- still refer to the resulting document after another rewrite.
            file.added = file.added + change.added
            file.removed = file.removed + change.removed
            file.lines = change.lines
            file.saved = change.saved
            file.repeated = true
        elseif #files < 100 then
            table.insert(files, change)
            by_path[change.path] = change
        else
            entry.more_changes = true
        end
    end
    entry.changes = files
    red.state.activity_history = history
    if #rows > 0 then
        M.render_activity()
    else
        M.render_conversation()
    end
end

red.on("agent:changes", M.file_changes)

local function file_label(file)
    local verb = file.created and "Created " or "Modified "
    local state = file.saved and "Saved" or "Unsaved"
    return verb .. file.label .. " +" .. file.added .. " −" .. file.removed .. " · " .. state
end

local function action(blocks, id, label)
    table.insert(blocks, { id = id, kind = "action", format = "plain", text = label })
end

-- Commands and disk patches run outside Red's attributed edit path. Keep
-- their status visible without counting them as editor transactions.
local function present_results(blocks, entry)
    local results = {}
    for _, row in ipairs(entry.rows) do
        if
            util.starts_with(row.title, "Exit ")
            or util.starts_with(row.title, "$ ")
            or util.starts_with(row.title, "Disk patch · ")
            or (
                row.kind == "edit"
                and not row.retried
                and (row.status == "failed" or row.status == "cancelled")
            )
            or util.starts_with(row.title, "Unchanged ")
        then
            table.insert(results, M.short_activity_row(row))
        end
    end
    if #results == 0 then
        return
    end
    local start = math.max(1, #results - 4)
    local text = table.concat(results, "\n", start)
    if start > 1 then
        text = "  " .. (start - 1) .. " earlier results in Activity\n" .. text
    end
    table.insert(blocks, {
        id = "results:" .. entry.id,
        kind = "activity",
        format = "plain",
        text = text,
    })
end

function M.present_changes(blocks, entry)
    present_results(blocks, entry)
    local files = entry.changes
    if not files or #files == 0 then
        return
    end
    local id = "change:" .. entry.id
    local title = M.add_activity_count("Changes", #files, "file in Red", "files in Red")
    if entry.more_changes then
        title = title .. " shown"
    end
    for _, file in ipairs(files) do
        if file.repeated then
            title = title .. " · edit totals"
            break
        end
    end
    action(blocks, id, "▸ " .. title .. " · Review")
    for index, file in ipairs(files) do
        if index > 5 then
            action(blocks, id .. ":more", "  View all " .. #files .. " files…")
            break
        end
        local text = file_label(file)
        if index == 1 and file.created then
            text = text .. " · Open first file"
        end
        action(blocks, id .. ":" .. index, "  " .. text)
    end
end

local function jump(path, line)
    red.ui.focus_editor()
    red.editor.open_location { path = path, line = line, column = 0 }
end

local function review(entry)
    local items = red.array()
    local status = "Latest edit per file · :AgentHistory shows diffs"
    for index, file in ipairs(entry.changes) do
        if #file.lines == 64 then
            status = "Latest edit · first 64 hunks per file · :AgentHistory for diffs"
        end
        for n, line in ipairs(file.lines) do
            table.insert(items, {
                id = index .. ":" .. n,
                label = file.label .. ":" .. (line + 1),
                detail = file_label(file),
                data = { path = file.path, line = line },
            })
        end
    end
    red.ui.open_picker("Agent changes", items, {
        placeholder = "Jump to an edited line…",
        status = status,
        presentation = "compact",
        item_layout = "label_first",
    }, {
        selected = function(item)
            jump(item.data.path, item.data.line)
        end,
    })
end

function M.open_change(block_id)
    for _, entry in ipairs(red.state.activity_history) do
        if entry.changes then
            local id = "change:" .. entry.id
            if block_id == id or block_id == id .. ":more" then
                review(entry)
                return
            end
            for index, file in ipairs(entry.changes) do
                if block_id == id .. ":" .. index then
                    jump(file.path, file.lines[1])
                    return
                end
            end
        end
    end
end

red.command {
    name = "AgentChanges",
    title = "Review recent agent changes",
    category = "Agent",
    description = "Jump to a hunk from the most recent turn with file edits",
    scope = "global",
    run = function()
        local history = red.state.activity_history
        for i = #history, 1, -1 do
            if history[i].changes and #history[i].changes > 0 then
                review(history[i])
                return
            end
        end
        red.ui.message("No recent agent file edits · :AgentHistory shows open files")
    end,
}

return M
