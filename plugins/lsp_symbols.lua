-- Document-symbol, workspace-symbol, and reference pickers backed by LSP requests.
--
-- Picker rows retain serialized source locations and open them through the plugin
-- location contract, including explicit column encoding. Live workspace queries filter and
-- rank the current rows locally while debounced LSP results replace the picker candidates;
-- request IDs keep late responses from replacing newer flows. Large symbol and reference
-- responses are converted in cancellable timer batches so no callback monopolizes the Lua
-- instruction budget; a final safety ceiling bounds pathological server responses.
local red = require("red")
local util = red.util
local batches = {}
local M = {}

function M.initial_state()
    return {
        active_progress = red.array(),
        icons_enabled = true,
        icon_overrides = {},
        batch_timer = "",
        batch_index = 0,
        batch_total = 0,
        batch_kind = "",
        batch_workspace_only = false,
        reference_file = "",
        workspace_query = "",
        workspace_query_timer = "",
        request = -1,
        waiting_for_references = false,
    }
end

function M.initialize_symbol_batches()
    batches["lsp_symbol_batch_symbols"] = red.array()
    batches["lsp_symbol_batch_items"] = red.array()
end

red.lifecycle("activate", M.initialize_symbol_batches)

function M.max_batch_records()
    return 4096
end

function M.save_state(value)
    red.state = value
end

function M.icon_config_loaded(_, event)
    local symbols = event.value.lsp_symbols
    local options = type(symbols) == "table" and symbols.icons
    if type(options) ~= "table" then
        return
    end
    local current = util.copy(red.state)
    current.icons_enabled = util.boolean(options.enabled, true)
    if util.present(options.overrides) then
        current.icon_overrides = options.overrides
    end
    M.save_state(current)
end

red.configure("plugin_config", M.icon_config_loaded)

function M.symbol_icon(kind)
    local current = util.copy(red.state)
    if not current.icons_enabled then
        return ""
    end
    local override = current.icon_overrides[red.text.lower(kind)]
    if util.present(override) then
        return util.text(override)
    end
    return red.json.null
end

function M.track_lsp_progress(_, event)
    local kind = event.kind
    if not util.present(kind) then
        return
    end
    if not util.present(event.token) or kind ~= "begin" and kind ~= "report" and kind ~= "end" then
        return
    end
    local token = util.text(event.token)
    if token == "" then
        token = "" .. util.integer(event.token, -1)
    end
    local client = "LSP"
    if util.present(event.lsp_client) then
        local value = event.lsp_client
        client = value.name
        if util.present(value.workspace_root) then
            local root = value.workspace_root
            client = client .. ":" .. root
        end
    end
    local key = client .. ":" .. token
    local current = util.copy(red.state)
    local active = red.array()
    for _, progress in ipairs(current.active_progress) do
        if progress ~= key then
            table.insert(active, progress)
        end
    end
    if kind ~= "end" and #active < 32 then
        table.insert(active, key)
    end
    current.active_progress = active
    local resume_references = kind == "end"
        and #active == 0
        and current.waiting_for_references
        and current.request == -1
        and util.present(current.picker)
    if resume_references then
        current.waiting_for_references = false
    end
    M.save_state(current)
    if resume_references then
        M.resume_reference_request()
    end
end

red.on("lsp:progress", M.track_lsp_progress)

function M.has_active_lsp_progress()
    return #red.state.active_progress > 0
end

function M.document_symbols()
    M.begin_symbol_flow()
    -- Open the picker before the request: the reply can take a while, and keys typed in the
    -- meantime are meant as its filter.
    local handle = red.ui.open_picker("Document Symbols", red.array(), {
        placeholder = "Filter document symbols",
        status = "Loading document symbols",
        busy = true,
        item_layout = "label_first",
    }, { selected = M.open_symbol_selection, cancelled = M.symbol_picker_cancelled })
    local request_id = red.lsp.document_symbols(M.show_document_symbols)
    local current = util.copy(red.state)
    current.picker = handle
    current.request = request_id
    M.save_state(current)
end

red.command {
    name = "LspDocumentSymbols",
    title = "Show document symbols",
    category = "LSP",
    description = "Find symbols in the current document",
    aliases = { "outline", "symbols" },
    scope = "global",
    run = M.document_symbols,
}

function M.workspace_symbols()
    M.begin_symbol_flow()
    local handle = red.ui.open_picker("Workspace Symbols", red.array(), {
        placeholder = "Type to search workspace symbols",
        status = "Loading workspace symbols",
        busy = true,
        item_layout = "label_first",
    }, {
        query = M.workspace_query,
        selected = M.open_symbol_selection,
        cancelled = M.symbol_picker_cancelled,
    })
    local current = util.copy(red.state)
    current.picker = handle
    M.save_state(current)
    M.request_workspace_symbols("")
end

red.command {
    name = "LspWorkspaceSymbols",
    title = "Search workspace symbols",
    category = "LSP",
    description = "Find symbols across the workspace",
    aliases = { "symbols" },
    scope = "global",
    run = M.workspace_symbols,
}

function M.workspace_query(query)
    if not util.present(red.state.picker) then
        return
    end
    M.cancel_symbol_batch()
    M.schedule_workspace_query(query)
end

function M.schedule_workspace_query(query)
    local current = util.copy(red.state)
    if current.workspace_query_timer ~= "" then
        red.time.cancel_timeout(current.workspace_query_timer)
    end
    current.workspace_query = query
    current.workspace_query_timer = red.time.set_timeout(100)
    -- Invalidate any request that predates the current picker query. Its eventual
    -- callback will be ignored even if it arrives before the debounce expires.
    current.request = -1
    M.save_state(current)
end

function M.cancel_workspace_query()
    local current = util.copy(red.state)
    if current.workspace_query_timer ~= "" then
        red.time.cancel_timeout(current.workspace_query_timer)
    end
    current.workspace_query = ""
    current.workspace_query_timer = ""
    M.save_state(current)
end

function M.request_workspace_symbols(query)
    local request_id = red.lsp.workspace_symbols(query, M.update_workspace_symbols)
    local current = util.copy(red.state)
    current.request = request_id
    M.save_state(current)
end

function M.references()
    M.begin_symbol_flow()
    local waiting = M.has_active_lsp_progress()
    local status = "Fetching references…"
    if waiting then
        status = "Waiting for language server…"
    end
    local handle = red.ui.open_picker("References", red.array(), {
        placeholder = "Filter references",
        status = status,
        busy = true,
        item_layout = "label_first",
    }, { selected = M.open_reference_selection, cancelled = M.symbol_picker_cancelled })
    local current = util.copy(red.state)
    current.picker = handle
    current.waiting_for_references = waiting
    M.save_state(current)
    if waiting then
        return
    end
    M.request_references()
end

red.command {
    name = "LspReferences",
    title = "Find references",
    category = "LSP",
    description = "Find references to the symbol under the cursor",
    aliases = { "usages", "references" },
    run = M.references,
}

function M.request_references()
    local request_id = red.lsp.references(M.show_references)
    local current = util.copy(red.state)
    current.request = request_id
    current.waiting_for_references = false
    M.save_state(current)
end

function M.resume_reference_request()
    local handle = red.state.picker
    if not util.present(handle) then
        return
    end
    red.ui.update_picker_status(handle, "Fetching references…")
    red.ui.update_picker_busy(handle, true)
    M.request_references()
end

function M.wait_for_lsp_progress(handle)
    local current = util.copy(red.state)
    current.request = -1
    current.waiting_for_references = true
    M.save_state(current)
    red.ui.update_picker_status(handle, "Waiting for language server…")
    red.ui.update_picker_busy(handle, true)
end

function M.show_document_symbols(result, request_id)
    local current = util.copy(red.state)
    if request_id ~= current.request then
        return
    end
    current.request = -1
    M.save_state(current)
    local handle = current.picker
    if not util.present(handle) then
        return
    end
    if not result.ok then
        M.finish_symbol_flow()
        red.ui.close_picker(handle)
        red.ui.message("Document symbols unavailable: " .. result.error)
        return
    end
    local count = #result.symbols
    if count == 0 then
        M.finish_symbol_flow()
        red.ui.close_picker(handle)
        red.ui.warn("No document symbols found")
        return
    end
    if count <= 64 and result.total <= count then
        local items = M.symbol_items(result.symbols, false)
        red.ui.update_picker_items(handle, items)
        red.ui.update_picker_status(handle, #items .. " symbols")
        red.ui.update_picker_busy(handle, false)
        return
    end
    red.ui.update_picker_status(handle, "Loading 0/" .. count .. " symbols")
    M.start_symbol_batch(
        util.slice(result.symbols, 0, M.max_batch_records()),
        false,
        handle,
        result.total
    )
end

function M.update_workspace_symbols(result, request_id)
    local current = util.copy(red.state)
    if request_id ~= current.request then
        return
    end
    current.request = -1
    M.save_state(current)
    local current = util.copy(red.state)
    local handle = current.picker
    if not util.present(handle) then
        return
    end
    if not result.ok then
        M.cancel_symbol_batch()
        red.ui.update_picker_items(handle, red.array())
        red.ui.update_picker_status(handle, "Workspace symbols unavailable: " .. result.error)
        red.ui.update_picker_busy(handle, false)
        return
    end
    local received = #result.symbols
    if received > 64 or result.total > received then
        M.start_symbol_batch(
            util.slice(result.symbols, 0, M.max_batch_records()),
            true,
            handle,
            result.total
        )
        red.ui.update_picker_status(handle, "Loading 0/" .. received .. " symbols")
        return
    end
    M.cancel_symbol_batch()
    local items = M.symbol_items(result.symbols, true)
    local count = #items
    red.ui.update_picker_items(handle, items)
    red.ui.update_picker_status(handle, count .. " symbols")
    red.ui.update_picker_busy(handle, false)
end

function M.start_symbol_batch(symbols, workspace_only, handle, total)
    M.cancel_symbol_batch()
    local current = util.copy(red.state)
    batches["lsp_symbol_batch_symbols"] = symbols
    batches["lsp_symbol_batch_items"] = red.array()
    current.batch_index = 0
    current.batch_total = total
    current.batch_picker = handle
    current.batch_kind = "symbols"
    current.batch_workspace_only = workspace_only
    M.save_state(current)
    M.schedule_symbol_batch()
end

function M.start_reference_batch(references, total, file, position, handle)
    M.cancel_symbol_batch()
    local current = util.copy(red.state)
    batches["lsp_symbol_batch_symbols"] = references
    batches["lsp_symbol_batch_items"] = red.array()
    current.batch_index = 0
    current.batch_total = total
    current.batch_picker = handle
    current.batch_kind = "references"
    current.batch_workspace_only = false
    current.reference_file = file
    current.reference_position = position
    M.save_state(current)
    M.schedule_symbol_batch()
end

function M.schedule_symbol_batch()
    local current = util.copy(red.state)
    current.batch_timer = red.time.set_timeout(0)
    M.save_state(current)
end

function M.symbol_batch_timeout(_, event)
    local current = util.copy(red.state)
    if event.timer_id == current.workspace_query_timer then
        local query = current.workspace_query
        local handle = current.picker
        if not util.present(handle) then
            M.cancel_workspace_query()
            return
        end
        current.workspace_query_timer = ""
        M.save_state(current)
        red.ui.update_picker_busy(handle, true)
        red.ui.update_picker_status(handle, "Searching workspace symbols")
        M.request_workspace_symbols(query)
        return
    end
    if event.timer_id ~= current.batch_timer then
        return
    end
    current.batch_timer = ""
    M.save_state(current)
    local current = util.copy(red.state)
    local symbols = batches["lsp_symbol_batch_symbols"]
    local batch = red.array()
    local index = current.batch_index
    local handle = current.batch_picker
    if not util.present(handle) then
        M.clear_symbol_batch()
        return
    end
    if current.picker ~= handle then
        M.clear_symbol_batch()
        return
    end
    local kind = current.batch_kind
    local workspace_only = current.batch_workspace_only
    local processed = 0
    while index < util.length(symbols) and processed < 64 do
        local value = symbols[index + 1]
        if kind == "references" then
            local position = current.reference_position
            if not util.present(position) then
                M.clear_symbol_batch()
                return
            end
            if not M.is_current_reference(value, current.reference_file, position) then
                table.insert(batch, M.reference_item(value))
            end
        elseif not workspace_only or M.is_workspace_symbol_kind(value.kind_name) then
            table.insert(batch, M.symbol_item(value, workspace_only))
        end
        index = index + 1
        processed = processed + 1
    end
    -- Extend the stored items once per batch, not once per record.
    local current = util.copy(red.state)
    local items = util.extend(batches["lsp_symbol_batch_items"], batch)
    batches["lsp_symbol_batch_items"] = items
    current.batch_index = index
    M.save_state(current)
    red.ui.update_picker_items(handle, items)
    local noun = "symbols"
    if kind == "references" then
        noun = "references"
    end
    if index < util.length(symbols) then
        red.ui.update_picker_status(
            handle,
            "Loading " .. index .. "/" .. util.length(symbols) .. " " .. noun
        )
        M.schedule_symbol_batch()
        return
    end
    local status = #items .. " " .. noun
    if current.batch_total > util.length(symbols) then
        status = status
            .. " (results truncated: first "
            .. util.length(symbols)
            .. " of "
            .. current.batch_total
        if kind == "symbols" and workspace_only then
            status = status .. "; type to narrow"
        end
        status = status .. ")"
    end
    red.ui.update_picker_status(handle, status)
    red.ui.update_picker_busy(handle, false)
    M.clear_symbol_batch()
end

red.on("timeout:callback", M.symbol_batch_timeout)

function M.cancel_symbol_batch()
    local timer = red.state.batch_timer
    if timer ~= "" then
        red.time.cancel_timeout(timer)
    end
    M.clear_symbol_batch()
end

function M.clear_symbol_batch()
    local current = util.copy(red.state)
    current.batch_timer = ""
    batches["lsp_symbol_batch_symbols"] = red.array()
    batches["lsp_symbol_batch_items"] = red.array()
    current.batch_index = 0
    current.batch_total = 0
    current.batch_picker = nil
    current.batch_kind = ""
    current.batch_workspace_only = false
    current.reference_file = ""
    current.reference_position = nil
    M.save_state(current)
end

function M.stop_symbol_flows()
    M.begin_symbol_flow()
end

red.lifecycle("deactivate", M.stop_symbol_flows)

function M.show_references(result, request_id)
    local current = util.copy(red.state)
    if request_id ~= current.request then
        return
    end
    local handle = current.picker
    if not util.present(handle) then
        return
    end
    current.request = -1
    M.save_state(current)
    if not result.ok then
        if M.has_active_lsp_progress() and #util.split(result.error, "timed out") > 1 then
            M.wait_for_lsp_progress(handle)
            return
        end
        M.finish_symbol_flow()
        red.ui.close_picker(handle)
        red.ui.message("References unavailable: " .. result.error)
        return
    end
    local received = #result.references
    if received > 64 or result.total > received then
        red.ui.update_picker_status(handle, "Loading 0/" .. received .. " references")
        local references = util.slice(result.references, 0, M.max_batch_records())
        M.start_reference_batch(references, result.total, result.file, result.position, handle)
        return
    end
    local filtered = red.array()
    for _, location in ipairs(result.references) do
        if not M.is_current_reference(location, result.file, result.position) then
            table.insert(filtered, location)
        end
    end
    local count = #filtered
    if count == 0 then
        if M.has_active_lsp_progress() then
            M.wait_for_lsp_progress(handle)
            return
        end
        M.finish_symbol_flow()
        red.ui.close_picker(handle)
        red.ui.warn("No references found")
        return
    end
    if count == 1 then
        M.finish_symbol_flow()
        red.ui.close_picker(handle)
        M.open_reference(filtered[1])
        return
    end
    local items = red.array()
    for _, location in ipairs(filtered) do
        table.insert(items, M.reference_item(location))
    end
    red.ui.update_picker_items(handle, items)
    red.ui.update_picker_status(handle, count .. " references")
    red.ui.update_picker_busy(handle, false)
end

function M.symbol_items(symbols, workspace_only)
    local items = red.array()
    for _, symbol in ipairs(symbols) do
        if not workspace_only or M.is_workspace_symbol_kind(symbol.kind_name) then
            table.insert(items, M.symbol_item(symbol, workspace_only))
        end
    end
    return items
end

function M.symbol_item(symbol, workspace)
    local line = symbol.selection_range.start.line
    local character = symbol.selection_range.start.character
    local location = line + 1 .. ":" .. character + 1
    if workspace then
        location = symbol.file .. ":" .. location
    end
    return {
        id = "symbol:"
            .. symbol.kind_name
            .. ":"
            .. symbol.file
            .. ":"
            .. line
            .. ":"
            .. character
            .. ":"
            .. symbol.name,
        icon = M.symbol_icon(symbol.kind_name),
        label = symbol.name,
        kind = symbol.kind_name,
        annotation = symbol.detail,
        detail = location,
        data = { symbol = symbol, tree = not workspace },
        preview = { path = symbol.file, line = line, column = character },
    }
end

function M.reference_item(location)
    local line = location.range.start.line
    local character = location.range.start.character
    local position = line + 1 .. ":" .. character + 1
    local path = util.replace(location.file, "\\", "/")
    local parts = util.split(path, "/")
    local filename = util.text(parts[#parts], path)
    local parents = red.array()
    local index = 0
    while index < #parts - 1 do
        table.insert(parents, parts[index + 1])
        index = index + 1
    end
    return {
        id = "reference:" .. location.file .. ":" .. line .. ":" .. character,
        icon = M.symbol_icon("Reference"),
        label = filename .. ":" .. position,
        kind = "Reference",
        annotation = table.concat(parents, "/"),
        data = { location = location, search_path = path .. ":" .. position },
        preview = { path = location.file, line = line, column = character },
    }
end

function M.open_symbol_selection(item)
    M.finish_symbol_flow()
    M.open_symbol(util.get(item, "data", "symbol"))
end

function M.open_reference_selection(item)
    M.finish_symbol_flow()
    M.open_reference(util.get(item, "data", "location"))
end

function M.symbol_picker_cancelled(event)
    M.finish_symbol_flow()
end

function M.begin_symbol_flow()
    local handle = red.state.picker
    M.finish_symbol_flow()
    if util.present(handle) then
        local handle = handle
        red.ui.close_picker(handle)
    end
end

function M.finish_symbol_flow()
    local current = util.copy(red.state)
    current.picker = nil
    current.waiting_for_references = false
    M.save_state(current)
    M.cancel_workspace_query()
    M.cancel_symbol_batch()
    local current = util.copy(red.state)
    current.request = -1
    M.save_state(current)
end

function M.open_symbol(symbol)
    red.editor.open_location {
        path = symbol.file,
        line = symbol.selection_range.start.line,
        column = symbol.selection_range.start.character,
        column_encoding = "utf-16",
    }
end

function M.open_reference(location)
    red.editor.open_location {
        path = location.file,
        line = location.range.start.line,
        column = location.range.start.character,
        column_encoding = "utf-16",
    }
end

function M.is_current_reference(location, file, position)
    return location.file == file
        and location.range.start.line <= position.line
        and location.range["end"].line >= position.line
end

function M.is_workspace_symbol_kind(kind)
    return kind == "Class"
        or kind == "Constructor"
        or kind == "Enum"
        or kind == "Field"
        or kind == "Function"
        or kind == "Interface"
        or kind == "Method"
        or kind == "Module"
        or kind == "Namespace"
        or kind == "Package"
        or kind == "Property"
        or kind == "Struct"
        or kind == "Trait"
end

red.state = M.initial_state()
