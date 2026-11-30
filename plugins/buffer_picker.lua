-- The editor supplies buffers in recency order. Keep its stable IDs and UTF-8
-- cursor locations when filtering, previewing and opening splits.
local red = require("red")
local preview_enabled = true
local picker

local function preview(file)
    if preview_enabled and type(file.path) == "string" then
        return { path = file.path, line = file.line, column = file.column }
    end
end

local function row(buffer)
    local name = type(buffer.display_path) == "string" and buffer.display_path or buffer.name
    local path = name:gsub("\\", "/")
    local parent, label = path:match("^(.*)/([^/]*)$")
    if buffer.name == "[No Name]" then
        label = buffer.name .. " #" .. buffer.id
    end
    local detail = {}
    if buffer.dirty then
        table.insert(detail, "● modified")
    end
    if buffer.active then
        table.insert(detail, "current")
    end
    return {
        id = "buffer:" .. buffer.id,
        kind = type(buffer.path) == "string" and "FilePath" or "Buffer",
        label = label or path,
        annotation = parent or "",
        detail = table.concat(detail, " · "),
        data = {
            id = buffer.id,
            path = buffer.path,
            search_path = path,
            dirty = buffer.dirty,
            active = buffer.active,
            line = buffer.line,
            column = buffer.column,
        },
        preview = preview(buffer),
    }
end

local function show(ctx)
    if picker then
        picker:close()
        picker = nil
    end
    local buffers, err = ctx.buffers.list()
    if buffers == nil then
        return nil, err
    end

    local rows, dirty, selection = red.array(), 0, ""
    for i, buffer in ipairs(buffers) do
        if i > 500 then
            break
        end
        rows[i] = row(buffer)
        if buffer.dirty then
            dirty = dirty + 1
        end
        if buffer.alternate or (selection == "" and buffer.active) then
            selection = rows[i].id
        end
    end
    local status = #rows .. (#rows == 1 and " buffer" or " buffers")
    if dirty > 0 then
        status = status .. " · " .. dirty .. " modified"
    end
    if #rows < #buffers then
        status = status .. " (results truncated)"
    end

    local view
    local function dismiss()
        if view == picker then
            picker = nil
        end
    end
    local function action(event)
        if event.action == "toggle_preview" then
            preview_enabled = not preview_enabled
            for _, item in ipairs(rows) do
                item.preview = preview(item.data)
            end
            view:items(rows)
            return
        end
        local direction = event.action:match("^open_(.*)$")
        if direction ~= "vertical" and direction ~= "horizontal" then
            return
        end
        local data = event.item.data
        if type(data.path) ~= "string" or data.path == "" then
            ctx.ui.message("Save an unnamed buffer before opening it in a split")
            return
        end
        view:close()
        dismiss()
        ctx.editor.open_location({
            path = data.path,
            line = data.line,
            column = data.column,
            column_encoding = "utf8-byte",
        }, direction)
    end

    view = ctx.ui.picker {
        title = "Buffers",
        items = rows,
        options = {
            placeholder = "Search open buffers…",
            status = status,
            initial_selection = selection,
            item_layout = "label_first",
            actions = {
                { action = "open_horizontal", key = "Ctrl-s", label = "Open horizontal split" },
                { action = "open_vertical", key = "Ctrl-v", label = "Open vertical split" },
                { action = "toggle_preview", key = "Alt-p / F4", label = "Toggle preview" },
            },
        },
        selected = function(item)
            dismiss()
            ctx.buffers.open(item.data.id)
        end,
        cancelled = dismiss,
        action = action,
    }
    picker = view
end

red.command {
    name = "BufferPicker",
    title = "Open buffer picker",
    category = "Buffer",
    description = "Find and switch between open buffers",
    aliases = { "buffers" },
    scope = "global",
    run = function(ctx)
        return ctx.tasks.latest("buffers", show)
    end,
}
