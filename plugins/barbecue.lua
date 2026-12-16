-- Per-window breadcrumb bar derived from buffers, symbols, cursor state, and theme.
--
-- Refreshes are coalesced through one timeout so cursor and window event bursts do not
-- repeatedly query LSP. Window IDs, rather than tree-order indexes, own rendered bars;
-- symbol ancestry is resolved from the small set of ranges containing the cursor; deactivate
-- cancels pending work and removes the plugin's chrome.
local red = require("red")
local util = red.util
local M = {}

function M.initial_state()
    return {
        windows = red.array(),
        symbols = red.array(),
        fallback_symbols = red.array(),
        segments = {},
        rendered_windows = red.array(),
        timer = "",
        context_loaded = false,
        info_loaded = false,
        separator = "",
        nerd_font = true,
        show_directory = true,
        show_folder_icon = false,
        show_file = true,
        show_symbols = true,
        icon_overrides = {},
        enabled = true,
        truncate_marker = "…",
    }
end

function M.initialize_barbecue()
    M.create_bar()
    M.refresh {}
end

red.lifecycle("activate", M.initialize_barbecue)

function M.create_bar()
    red.ui.create_window_bar("barbecue", {
        edge = "top",
        overflow = "truncate_left",
        priority = 100,
        truncate_marker = util.text(red.state.truncate_marker, "…"),
        style = M.normal_style(),
    })
end

function M.refresh(event)
    if red.state.context_loaded and not red.state.enabled then
        return
    end
    if not red.state.context_loaded then
        red.config.read(M.config_loaded)
    end
    red.editor.windows(M.windows_loaded)
    if not red.state.info_loaded then
        local info = red.snapshot.info()
        M.info_loaded(info)
    end
end

red.on("editor:ready", function(_, event)
    return M.refresh(event)
end)
red.on("editor:state_restored", function(_, event)
    return M.refresh(event)
end)
red.on("window:focused", function(_, event)
    return M.refresh(event)
end)
red.on("window:layout_changed", function(_, event)
    return M.refresh(event)
end)
red.on("window:buffer_changed", function(_, event)
    return M.refresh(event)
end)
red.on("window:closed", function(_, event)
    return M.refresh(event)
end)
red.on("file:opened", function(_, event)
    return M.refresh(event)
end)

function M.refresh_theme(_, event)
    red.state.info_loaded = false
    M.refresh {}
end

red.on("theme:changed", M.refresh_theme)

function M.schedule_refresh(_, event)
    local timer = util.text(red.state.timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.timer = red.time.set_timeout(120)
end

red.on("buffer:changed", M.schedule_refresh)

function M.timeout_callback(_, event)
    if event.timer_id == red.state.timer then
        red.state.timer = ""
        M.refresh {}
    end
end

red.on("timeout:callback", M.timeout_callback)

function M.config_loaded(event)
    local config = event.value
    red.state.context_loaded = true
    local options = config.plugin_config.barbecue
    if util.present(options) then
        red.state.enabled = util.boolean(options.enabled, true)
        red.state.truncate_marker = util.text(options.truncate_marker, "…")
        red.state.separator = util.text(options.separator, "")
        red.state.nerd_font = util.boolean(options.nerd_font, true)
        red.state.show_directory = util.boolean(options.show_directory, true)
        red.state.show_folder_icon = util.boolean(options.show_folder_icon)
        red.state.show_file = util.boolean(options.show_file, true)
        red.state.show_symbols = util.boolean(options.show_symbols, true)
        if util.present(options.icons) and util.present(options.icons.overrides) then
            red.state.icon_overrides = options.icons.overrides
        end
    end
    if not red.state.enabled then
        red.ui.close_window_bar("barbecue")
        return
    end
    M.create_bar()
    M.render_windows()
end

function M.windows_loaded(result)
    M.retain_rendered_windows(result.windows)
    red.state.windows = result.windows
    M.render_windows()
    if not red.state.show_symbols then
        return
    end
    local buffers = red.array()
    for _, window in ipairs(result.windows) do
        local buffer_index = util.integer(window.buffer_index, -1)
        if
            buffer_index < 0
            or util.text(window.buffer_path) == ""
            or M.has_symbols_for(window)
            or util.contains(buffers, window.document_id)
        then
            goto continue_1
        end
        table.insert(buffers, window.document_id)
        red.lsp.document_symbols(buffer_index, M.symbols_loaded)
        ::continue_1::
    end
end

function M.info_loaded(info)
    red.state.info = info
    red.state.info_loaded = true
    M.render_windows()
end

function M.symbols_loaded(result)
    if not util.boolean(result.ok) then
        return
    end
    local current = false
    for _, window in ipairs(red.state.windows) do
        if window.document_id == result.document_id and window.revision == result.revision then
            current = true
        end
    end
    if not current then
        return
    end
    local records = red.array()
    local should_add = true
    for _, record in ipairs(red.state.symbols) do
        if record.document_id ~= result.document_id then
            table.insert(records, record)
        elseif util.integer(record.revision, -1) > util.integer(result.revision, -1) then
            table.insert(records, record)
            should_add = false
        end
    end
    if should_add then
        table.insert(records, M.symbol_record(result))
    end
    red.state.symbols = records
    M.render_windows()
end

function M.symbol_record(result)
    return {
        file = result.file,
        document_id = result.document_id,
        revision = result.revision,
        symbols = result.symbols,
    }
end

function M.file_saved(_, event)
    local records = red.array()
    for _, record in ipairs(red.state.symbols) do
        if record.document_id ~= event.document_id then
            table.insert(records, record)
        end
    end
    red.state.symbols = records
    local fallback_records = red.array()
    for _, record in ipairs(red.state.fallback_symbols) do
        if record.document_id ~= event.document_id then
            table.insert(fallback_records, record)
        end
    end
    red.state.fallback_symbols = fallback_records
    M.refresh {}
end

red.on("file:saved", M.file_saved)

function M.cursor_moved(_, event)
    local windows = red.array()
    local updated = red.json.null
    for _, window in ipairs(red.state.windows) do
        local window = util.copy(window)
        if util.integer(window.window_id, -1) == util.integer(event.window_id, -2) then
            window.lsp_position = {
                line = util.integer(event.y),
                character = util.integer(event.lsp_character, util.integer(event.x)),
            }
            updated = window
        end
        table.insert(windows, window)
    end
    red.state.windows = windows
    if util.present(updated) then
        M.render_window(updated)
    end
end

red.on("cursor:moved", M.cursor_moved)

function M.render_windows()
    for _, window in ipairs(red.state.windows) do
        M.render_window(window)
    end
end

function M.render_window(window)
    if M.should_defer_symbol_render(window) then
        return
    end
    local segments = M.segments_for(window)
    local cache = red.state.segments
    local key = util.integer(window.window_id, -1) .. ""
    if util.equal(cache[key], segments) then
        return
    end
    cache[key] = segments
    red.state.segments = cache
    M.remember_rendered_window(window)
    red.ui.update_window_bar("barbecue", window.window_id, segments)
end

function M.should_defer_symbol_render(window)
    if not red.state.show_symbols or M.has_symbols_for(window) then
        return false
    end
    for _, rendered in ipairs(red.state.rendered_windows) do
        if
            util.integer(rendered.window_id, -1) == util.integer(window.window_id, -2)
            and rendered.document_id == window.document_id
        then
            return true
        end
    end
    return false
end

function M.has_symbols_for(window)
    for _, record in ipairs(red.state.symbols) do
        if record.document_id == window.document_id and record.revision == window.revision then
            return true
        end
    end
    return false
end

function M.remember_rendered_window(window)
    local rendered_windows = red.array()
    for _, rendered in ipairs(red.state.rendered_windows) do
        if util.integer(rendered.window_id, -1) ~= util.integer(window.window_id, -1) then
            table.insert(rendered_windows, rendered)
        end
    end
    table.insert(
        rendered_windows,
        { window_id = window.window_id, document_id = window.document_id }
    )
    red.state.rendered_windows = rendered_windows
end

function M.retain_rendered_windows(windows)
    local rendered_windows = red.array()
    for _, rendered in ipairs(red.state.rendered_windows) do
        for _, window in ipairs(windows) do
            if util.integer(rendered.window_id, -1) == util.integer(window.window_id, -2) then
                table.insert(rendered_windows, rendered)
            end
        end
    end
    red.state.rendered_windows = rendered_windows
end

function M.segments_for(window)
    local segments = red.array()
    local parts = window.breadcrumb_components
    local file = "[No Name]"
    if #parts > 0 then
        file = util.text(parts[#parts], "[No Name]")
    end
    if red.state.show_directory then
        local index = 0
        for _, part in ipairs(parts) do
            if part ~= "" and part ~= "." and index < #parts - 1 then
                segments = M.add_separator(segments)
                local text = part
                if red.state.show_folder_icon and red.state.nerd_font then
                    text = " " .. text
                end
                table.insert(segments, {
                    id = "directory:" .. index .. ":" .. part,
                    text = text,
                    style = M.directory_style(),
                })
            end
            index = index + 1
        end
    end
    if red.state.show_file then
        segments = M.add_separator(segments)
        if red.state.nerd_font then
            table.insert(segments, {
                id = "file-icon",
                text = M.file_icon(file) .. " ",
                style = M.file_icon_style(file),
            })
        end
        table.insert(segments, { id = "file", text = file, style = M.file_style() })
    end
    if red.state.show_symbols then
        local chain = M.symbol_chain(window)
        local index = 0
        for _, symbol in ipairs(chain) do
            segments = M.add_separator(segments)
            table.insert(segments, {
                id = "symbol:" .. symbol.id,
                text = M.symbol_icon(symbol.kind_name) .. " " .. symbol.name,
                style = M.symbol_style(symbol.kind_name, index == #chain - 1),
                action = "jump:" .. window.document_id .. ":" .. symbol.id,
            })
            index = index + 1
        end
    end
    return segments
end

function M.add_separator(segments)
    if #segments > 0 then
        table.insert(segments, {
            id = "separator:" .. #segments,
            text = " " .. util.text(red.state.separator, "") .. " ",
            style = M.separator_style(),
        })
    end
    return segments
end

-- Keep one line's candidates per immutable outline. Sending the entire
-- outline to the host copies every symbol on each cursor movement.
-- Include both boundary lines so the host still decides UTF-16 columns,
-- exclusive ends and ancestry using the original symbol order.
local function chain_at(record, position)
    local line = position.line
    if record.candidate_line ~= line then
        local candidates = red.array()
        for _, symbol in ipairs(record.symbols) do
            local range = symbol.range
            if range.start.line <= line and line <= range["end"].line then
                table.insert(candidates, symbol)
            end
        end
        record.candidate_line = line
        record.candidates = candidates
    end
    return red.lsp.symbol_chain(record.candidates, position, record.file)
end

function M.symbol_chain(window)
    local position = M.window_position(window)
    for _, record in ipairs(red.state.symbols) do
        if record.document_id == window.document_id and record.revision == window.revision then
            local chain = chain_at(record, position)
            if #chain > 0 then
                M.remember_fallback_symbols(record)
                return chain
            end
            -- A nonempty current outline is authoritative outside its scopes.
            if #record.symbols > 0 then
                return red.array()
            end
        end
    end
    for _, record in ipairs(red.state.fallback_symbols) do
        if record.document_id == window.document_id then
            return chain_at(record, position)
        end
    end
    return red.array()
end

function M.remember_fallback_symbols(snapshot)
    local records = red.array()
    local should_add = true
    for _, record in ipairs(red.state.fallback_symbols) do
        if record.document_id ~= snapshot.document_id then
            table.insert(records, record)
        elseif record.revision > snapshot.revision then
            table.insert(records, record)
            should_add = false
        end
    end
    if should_add then
        table.insert(records, snapshot)
    end
    red.state.fallback_symbols = records
end

function M.window_position(window)
    if util.present(window.lsp_position) then
        return window.lsp_position
    end
    return { line = util.integer(window.cursor.y), character = util.integer(window.cursor.x) }
end

function M.file_icon(file)
    if util.ends_with(file, ".rs") then
        return ""
    end
    if util.ends_with(file, ".ts") then
        return ""
    end
    if util.ends_with(file, ".tsx") then
        return ""
    end
    if util.ends_with(file, ".js") or util.ends_with(file, ".cjs") then
        return ""
    end
    if util.ends_with(file, ".json") then
        return ""
    end
    if util.ends_with(file, ".lua") then
        return ""
    end
    if util.ends_with(file, ".md") then
        return ""
    end
    if util.ends_with(file, ".toml") then
        return ""
    end
    return ""
end

function M.file_icon_style(file)
    local light = false
    if util.present(red.state.info) then
        local info = red.state.info
        light = red.color.is_light(info.theme.style.bg)
    end
    local color = M.file_icon_color(file, light)
    if not util.present(color) then
        return M.file_style()
    end
    return {
        semantic = { background = { "breadcrumb.background", "editor.background" } },
        style = { fg = color, bg = red.json.null, bold = false, italic = false },
    }
end

function M.file_icon_color(file, light)
    local parts = util.split(red.text.lower(file), ".")
    local extension = util.text(parts[#parts])
    if extension == "cjs" or extension == "js" or extension == "json" then
        if light then
            return M.rgb(102, 102, 32)
        end
        return M.rgb(203, 203, 65)
    end
    if extension == "fish" or extension == "sh" then
        if light then
            return M.rgb(58, 68, 70)
        end
        return M.rgb(77, 90, 94)
    end
    if extension == "jsx" then
        if light then
            return M.rgb(21, 129, 151)
        end
        return M.rgb(32, 194, 227)
    end
    if extension == "lock" then
        if light then
            return M.rgb(94, 94, 94)
        end
        return M.rgb(187, 187, 187)
    end
    if extension == "lua" then
        if light then
            return M.rgb(54, 107, 138)
        end
        return M.rgb(81, 160, 207)
    end
    if extension == "md" or extension == "markdown" then
        if light then
            return M.rgb(74, 74, 74)
        end
        return M.rgb(221, 221, 221)
    end
    if extension == "mjs" then
        if light then
            return M.rgb(80, 75, 30)
        end
        return M.rgb(241, 224, 90)
    end
    if extension == "rs" then
        if light then
            return M.rgb(111, 82, 66)
        end
        return M.rgb(222, 165, 132)
    end
    if extension == "toml" then
        if light then
            return M.rgb(117, 50, 25)
        end
        return M.rgb(156, 66, 33)
    end
    if extension == "ts" then
        if light then
            return M.rgb(54, 103, 124)
        end
        return M.rgb(81, 154, 186)
    end
    if extension == "tsx" then
        return M.rgb(19, 84, 191)
    end
    if extension == "zsh" then
        if light then
            return M.rgb(68, 112, 40)
        end
        return M.rgb(137, 224, 81)
    end
    return red.json.null
end

function M.rgb(red, green, blue)
    return { Rgb = { r = red, g = green, b = blue } }
end

function M.symbol_icon(kind)
    local override = util.text(red.state.icon_overrides[red.text.lower(kind)], "")
    if override ~= "" then
        return override
    end
    if kind == "Array" then
        return ""
    end
    if kind == "Boolean" then
        return "󰨙"
    end
    if kind == "Function" or kind == "Method" then
        return "󰊕"
    end
    if kind == "Class" then
        return ""
    end
    if kind == "Constant" then
        return "󰏿"
    end
    if kind == "Constructor" then
        return ""
    end
    if kind == "Event" then
        return ""
    end
    if kind == "Field" or kind == "Property" then
        return ""
    end
    if kind == "File" then
        return ""
    end
    if kind == "Key" then
        return ""
    end
    if kind == "Module" or kind == "Package" then
        return ""
    end
    if kind == "Namespace" then
        return "󰦮"
    end
    if kind == "Number" then
        return "󰎠"
    end
    if kind == "Object" then
        return ""
    end
    if kind == "Operator" then
        return ""
    end
    if kind == "String" then
        return ""
    end
    if kind == "Variable" then
        return "󰀫"
    end
    if kind == "Struct" then
        return "󰆼"
    end
    if kind == "Enum" or kind == "EnumMember" then
        return ""
    end
    if kind == "Interface" then
        return ""
    end
    if kind == "TypeParameter" then
        return ""
    end
    return ""
end

function M.normal_style()
    return {
        semantic = {
            foreground = { "breadcrumb.foreground", "editor.foreground" },
            background = { "breadcrumb.background", "editor.background" },
        },
    }
end

function M.separator_style()
    return {
        semantic = {
            foreground = { "breadcrumb.foreground", "descriptionForeground", "editor.foreground" },
            background = { "breadcrumb.background", "editor.background" },
        },
    }
end

function M.directory_style()
    return {
        semantic = {
            foreground = {
                "symbolIcon.folderForeground",
                "breadcrumb.foreground",
                "editor.foreground",
            },
            background = { "breadcrumb.background", "editor.background" },
        },
    }
end

function M.file_style()
    return {
        semantic = {
            foreground = {
                "symbolIcon.fileForeground",
                "breadcrumb.foreground",
                "editor.foreground",
            },
            background = { "breadcrumb.background", "editor.background" },
        },
    }
end

function M.symbol_style(kind, current)
    if not current then
        return {
            semantic = {
                foreground = {
                    M.kind_theme_key(kind),
                    "breadcrumb.foreground",
                    "editor.foreground",
                },
                background = { "breadcrumb.background", "editor.background" },
            },
        }
    end
    return {
        semantic = {
            foreground = {
                "breadcrumb.focusForeground",
                "breadcrumb.activeSelectionForeground",
                "list.activeSelectionForeground",
                "editor.foreground",
            },
            background = { "breadcrumb.background", "editor.background" },
            bold = true,
        },
    }
end

function M.kind_theme_key(kind)
    if kind == "Function" then
        return "symbolIcon.functionForeground"
    end
    if kind == "Method" then
        return "symbolIcon.methodForeground"
    end
    if kind == "Class" then
        return "symbolIcon.classForeground"
    end
    if kind == "Variable" then
        return "symbolIcon.variableForeground"
    end
    if kind == "Struct" then
        return "symbolIcon.structForeground"
    end
    if kind == "Enum" then
        return "symbolIcon.enumeratorForeground"
    end
    if kind == "Interface" then
        return "symbolIcon.interfaceForeground"
    end
    return "breadcrumb.foreground"
end

function M.bar_action(_, event)
    local action = util.text(event.action)
    if not util.starts_with(action, "jump:") then
        return
    end
    local parts = util.split(action, ":")
    local document_id = util.integer(parts[2], -1)
    -- Symbol IDs themselves contain colons; preserve the complete suffix.
    local prefix = "jump:" .. document_id .. ":"
    local symbol_id = util.slice(action, util.length(prefix))
    for _, record in ipairs(red.state.symbols) do
        if record.document_id ~= document_id then
            goto continue_1
        end
        for _, symbol in ipairs(record.symbols) do
            if symbol.id == symbol_id then
                red.editor.open_location {
                    path = symbol.file,
                    line = symbol.selection_range.start.line,
                    column = symbol.selection_range.start.character,
                    column_encoding = "utf-16",
                }
                return
            end
        end
        ::continue_1::
    end
end

red.on("window_bar:action:barbecue", M.bar_action)

function M.deactivate()
    local timer = util.text(red.state.timer)
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    red.state.timer = ""
    red.ui.close_window_bar("barbecue")
end

red.lifecycle("deactivate", M.deactivate)

red.state = M.initial_state()
