local red = require("red")
local util = red.util
local M = require("controller")

function M.history()
    red.state.history_open = true
    red.state.history_selected = ""
    red.ui.open_workspace(
        "agent-history",
        { title = "Edit history", detail_ratio = 56, min_two_pane_width = 88, detail_wrap = false }
    )
    M.refresh_history()
end

red.command {
    name = "AgentHistory",
    title = "Show agent history",
    category = "Agent",
    description = "Inspect previous agent transactions",
    aliases = { "transactions" },
    scope = "global",
    run = M.history,
}

function M.refresh_history()
    if red.state.history_open then
        red.documents.history("workspace", M.render_history)
    end
end

function M.history_title(entry)
    local title = entry.file
    if entry.origin.kind == "agent" then
        title = title .. " · Agent"
        if util.present(entry.turn) then
            local turn = entry.turn
            title = title .. ", turn " .. turn
        end
        if util.present(entry.prompt) then
            local prompt = entry.prompt
            if prompt ~= "" then
                title = title .. " · “" .. prompt .. "”"
            end
        end
    elseif entry.origin.kind == "plugin" then
        title = title .. " · " .. util.text(entry.origin.name, "plugin")
    else
        title = title .. " · You"
    end
    return title .. " · " .. entry.age
end

function M.history_row(entry)
    local by_agent = entry.origin.kind == "agent"
    local glyph = "· "
    local who = "you"
    if by_agent then
        -- The glyph already says "agent"; the turn says which request.
        glyph = "◆ "
        who = "agent"
        if util.present(entry.turn) then
            local turn = entry.turn
            who = "turn " .. turn
        end
    elseif entry.origin.kind == "plugin" then
        who = util.text(entry.origin.name, "plugin")
    end
    local change = ""
    if entry.added > 0 then
        change = "+" .. entry.added
    end
    if entry.removed > 0 then
        if change ~= "" then
            change = change .. " "
        end
        change = change .. "−" .. entry.removed
    end
    local right = { { text = who .. " · " .. entry.age, style = M.muted_style() } }
    if not entry.applied then
        table.insert(right, { text = " · undone", style = M.muted_style() })
    end
    local glyph_style = M.muted_style()
    if by_agent then
        glyph_style = M.heading_style()
    end
    return {
        id = "transaction:" .. entry.transaction_id,
        selectable = true,
        segments = {
            { text = glyph, style = glyph_style },
            { text = entry.file, style = M.normal_style() },
            { text = "  " .. change, style = M.muted_style() },
        },
        right_segments = right,
        data = {
            transaction_id = entry.transaction_id,
            title = M.history_title(entry),
            document = entry.document,
        },
    }
end

function M.history_empty_detail(text)
    return {
        { { text = text, style = M.muted_style() } },
        { { text = "", style = M.muted_style() } },
        {
            {
                text = "Edits by you and the agent in open files appear here, newest first.",
                style = M.muted_style(),
            },
        },
        {
            {
                text = "◆ marks the agent's edits. r reverts the selected edit as a new, undoable change.",
                style = M.muted_style(),
            },
        },
    }
end

function M.render_history(result)
    local rows = red.array()
    local agent_edits = 0
    local shown = 0
    local files = red.array()
    local selected_found = false
    local first_row = red.json.null
    for _, entry in ipairs(result.entries) do
        local by_agent = entry.origin.kind == "agent"
        if by_agent then
            agent_edits = agent_edits + 1
        end
        if red.state.history_agent_only and not by_agent then
            goto continue_1
        end
        if not util.contains(files, entry.file) then
            table.insert(files, entry.file)
        end
        local row = M.history_row(entry)
        shown = shown + 1
        if not util.present(first_row) then
            first_row = row
        end
        if row.id == red.state.history_selected then
            selected_found = true
            M.show_history_detail(
                row.id,
                util.get(row, "data", "title"),
                util.get(row, "data", "document")
            )
        end
        table.insert(rows, row)
        ::continue_1::
    end
    if not selected_found then
        if not util.present(first_row) then
            red.state.history_document = red.json.null
            red.state.history_detail_title = ""
            local empty = "No edits yet"
            if red.state.history_agent_only then
                empty = "No agent edits yet"
            end
            red.state.history_detail = M.history_empty_detail(empty)
        else
            M.show_history_detail(
                first_row.id,
                util.get(first_row, "data", "title"),
                util.get(first_row, "data", "document")
            )
        end
    end
    local total = #result.entries
    if util.present(result.total) then
        local value = result.total
        total = value
    end
    if total > #result.entries then
        table.insert(rows, {
            id = "history-truncated",
            selectable = false,
            segments = {
                {
                    text = "… older edits not shown; the history lists the newest "
                        .. #result.entries
                        .. " of "
                        .. total,
                    style = M.muted_style(),
                },
            },
        })
    end
    -- Count edits, not the informational rows added after them.
    local summary = shown .. " edits"
    if shown == 1 then
        summary = "1 edit"
    end
    if #files == 1 then
        summary = summary .. " in 1 file"
    end
    if #files > 1 then
        summary = summary .. " across " .. #files .. " files"
    end
    if not red.state.history_agent_only then
        summary = summary .. " · " .. agent_edits .. " by the agent"
    end
    local filter_label = "agent edits only"
    if red.state.history_agent_only then
        filter_label = "all edits"
    end
    red.ui.update_workspace("agent-history", {
        header = { { text = summary, style = M.muted_style() } },
        rows = rows,
        detail = red.state.history_detail,
        detail_document = red.state.history_document,
        detail_title = red.state.history_detail_title,
        actions = {
            { hint = { id = "r", key = "r", label = "revert edit", priority = "essential" } },
            { hint = { id = "a", key = "a", label = filter_label, priority = "essential" } },
        },
    })
end

function M.show_history_detail(id, title, document)
    red.state.history_selected = id
    red.state.history_detail_title = title
    red.state.history_document = document
    red.state.history_detail = red.array()
end

function M.history_event(_, event)
    if event.action == "q" or event.action == "escape" then
        red.state.history_open = false
        red.ui.close_workspace("agent-history")
        return
    end
    if event.action == "a" then
        red.state.history_agent_only = not red.state.history_agent_only
        M.refresh_history()
        return
    end
    local row = event.row
    if
        not util.present(row)
        or not util.present(row.data)
        or not util.present(row.data.transaction_id)
    then
        return
    end
    if event.action == "r" then
        red.documents.revert(row.data.transaction_id)
        M.refresh_history()
        return
    end
    -- Any way of moving the selection (keys, mouse, scrolling, filtering) must
    -- show that row's diff, so `r` always reverts the edit on screen.
    if row.id ~= red.state.history_selected then
        M.show_history_detail(row.id, row.data.title, row.data.document)
        M.refresh_history()
    end
end

red.on("workspace:event:agent-history", M.history_event)

return M
