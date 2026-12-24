local red = require("red")
local util = red.util
local M = require("controller")

function M.load_conversation(event)
    red.state.activity_history = red.array()
    local transcript = ""
    local blocks = red.array()
    local generation = 0
    for _, item in ipairs(event.items) do
        local role = util.text(item.role, "agent")
        local kind = "agent"
        local label = "Agent"
        local format = "markdown"
        if role == "user" then
            kind = "user"
            label = "You"
            format = "plain"
        end
        transcript = transcript .. label .. ": " .. util.text(item.text) .. "\n"
        generation = generation + 1
        table.insert(blocks, {
            id = util.text(item.id, kind .. ":" .. generation),
            kind = kind,
            format = format,
            text = util.text(item.text),
        })
    end
    red.state.transcript = transcript
    red.state.transcript_blocks = blocks
    red.state.block_generation = generation
    M.reset_stream_render()
    M.render_conversation()
    red.storage.set("transcript", transcript)
end

function M.render_conversation()
    if red.state.session_browser_open then
        return
    end
    local blocks = M.normalize_transcript_blocks(red.state.transcript_blocks)
    red.state.transcript_blocks = blocks
    local presented = red.array()
    local activity = {}
    for _, entry in ipairs(red.state.activity_history) do
        activity[entry.id] = entry
    end
    for _, block in ipairs(blocks) do
        local block = util.copy(block)
        local preview = ""
        local entry = block.kind == "activity" and activity[block.id]
        if entry and #entry.rows > 0 then
            block.kind = "action"
            if entry.expanded then
                block.text = "▾ " .. util.slice(block.text, 2)
                preview = M.activity_preview(entry.rows)
            end
        end
        if not entry or block.text ~= "" then
            table.insert(presented, block)
        end
        if preview ~= "" then
            table.insert(presented, {
                id = "activity-details:" .. block.id,
                kind = "action",
                format = "plain",
                text = preview,
            })
        end
        if entry then
            M.present_changes(presented, entry)
        end
    end
    blocks = presented
    -- Messages the core has not sent yet render below the conversation. A prompt
    -- returned for retry after a lost session is already in the transcript.
    blocks = M.with_unsent_prompts(blocks)
    if #blocks == 0 then
        blocks = {
            {
                id = "empty",
                kind = "activity",
                format = "plain",
                text = "Ask about this workspace, or ask for a change.\n\nEnter sends · Ctrl+J adds a line · Ctrl+P recalls\nCtrl+C stops a turn · follow-ups queue up\nOne u undoes an agent edit · :AgentHistory lists them",
            },
        }
    end
    red.ui.update_text_panel("agent-conversation", blocks)
    -- Full replacement already contains pending deltas; never append them twice.
    red.state.stream_delta = ""
    red.state.stream_trimmed = false
end

function M.with_unsent_prompts(blocks)
    local held = M.turn_running() or red.state.pane.paused
    local position = 0
    for _, prompt in ipairs(red.state.pane.queued) do
        local shown = false
        for _, block in ipairs(blocks) do
            if block.id == prompt.id then
                shown = true
            end
        end
        if not shown then
            local kind = "user"
            if held or position > 0 then
                kind = "queued"
            end
            table.insert(
                blocks,
                { id = prompt.id, kind = kind, format = "plain", text = prompt.text }
            )
        end
        position = position + 1
    end
    return blocks
end

function M.normalize_transcript_blocks(blocks)
    local normalized = red.array()
    for _, block in ipairs(blocks) do
        local kind = util.text(block.kind, "text")
        local format = "plain"
        if kind == "agent" or (kind == "activity" and block.format == "markdown") then
            format = "markdown"
        end
        table.insert(normalized, {
            id = util.text(block.id),
            kind = kind,
            format = format,
            text = util.text(block.text),
        })
    end
    return normalized
end

function M.legacy_transcript_blocks(transcript)
    local blocks = red.array()
    local index = 0
    local kind = ""
    local format = "plain"
    local text = ""
    local lines = util.split(transcript, "\n")
    local line_index = 0
    -- Older flat transcripts were capped by slicing their first characters. If
    -- that removed the leading role marker, infer the truncated fragment from
    -- the next intact turn: a following user turn means the fragment was the
    -- preceding agent response, while a following agent turn means it was the
    -- preceding user prompt. Agent is the safer fallback for a lone fragment
    -- because responses are normally much larger than prompts.
    local leading_kind = "agent"
    local leading_format = "markdown"
    for _, line in ipairs(lines) do
        if util.starts_with(line, "You: ") then
            break
        end
        if util.starts_with(line, "Agent: ") then
            leading_kind = "user"
            leading_format = "plain"
            break
        end
        if
            util.starts_with(line, "Error: ")
            or util.starts_with(line, "Activity: ")
            or util.starts_with(line, "System: ")
        then
            break
        end
    end
    for _, line in ipairs(lines) do
        line_index = line_index + 1
        if line == "" and line_index == #lines then
            goto continue_1
        end
        if line == "System: Agent stopped: end_turn" then
            goto continue_1
        end
        local next_kind = ""
        local next_format = "plain"
        local prefix = 0
        if util.starts_with(line, "You: ") then
            next_kind = "user"
            prefix = 5
        elseif util.starts_with(line, "Agent: ") then
            next_kind = "agent"
            next_format = "markdown"
            prefix = 7
        elseif util.starts_with(line, "Error: ") then
            next_kind = "error"
            prefix = 7
        elseif util.starts_with(line, "Activity: ") then
            next_kind = "activity"
            prefix = 10
        elseif util.starts_with(line, "System: ") then
            next_kind = "text"
            prefix = 8
        end
        if next_kind ~= "" then
            if kind ~= "" then
                table.insert(
                    blocks,
                    { id = kind .. ":" .. index, kind = kind, format = format, text = text }
                )
            end
            index = index + 1
            kind = next_kind
            format = next_format
            text = util.slice(line, prefix)
        else
            if kind == "" then
                index = index + 1
                kind = leading_kind
                format = leading_format
            else
                text = text .. "\n"
            end
            text = text .. line
        end
        ::continue_1::
    end
    if kind ~= "" then
        table.insert(
            blocks,
            { id = kind .. ":" .. index, kind = kind, format = format, text = text }
        )
    end
    return blocks
end

return M
