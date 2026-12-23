local red = require("red")
local util = red.util
local paths = require("path")
local M = require("controller")

function M.open_create_prompt(row, directory)
    local parent = row.path
    if row.kind ~= "directory" then
        parent = M.path_parent(row.path)
    end
    if directory then
        M.open_path_prompt("create_directory", "New directory", "", "", parent)
    else
        M.open_path_prompt("create", "New file or directory (trailing /)", "", "", parent)
    end
end

function M.open_path_prompt(kind, title, initial, source, parent)
    if source == "." then
        red.ui.message("The workspace root cannot be modified")
        return
    end
    red.state.pending_kind = kind
    red.state.pending_source = source
    red.state.pending_parent = parent
    red.ui.open_input(
        title,
        initial,
        { submitted = M.path_prompt_submitted, cancelled = M.path_prompt_cancelled }
    )
end

function M.path_prompt_cancelled(event)
    red.state.pending_kind = ""
    red.state.select_created_file = false
end

function M.path_prompt_submitted(value)
    local query = red.text.trim(value)
    if query == "" then
        return
    end
    local kind = util.text(red.state.pending_kind)
    local source = util.text(red.state.pending_source)
    local parent = util.text(red.state.pending_parent, ".")
    if kind == "create" or kind == "create_directory" then
        local create_kind = kind
        if kind == "create" and util.ends_with(query, "/") then
            create_kind = "create_directory"
        end
        red.state.select_created_file = create_kind == "create"
        M.request_path_operation { kind = create_kind, path = M.path_join(parent, query) }
        return
    end
    local destination = query
    if kind == "rename" then
        destination = M.path_join(parent, query)
    elseif kind == "basename" then
        destination = M.path_join(parent, query .. util.text(red.state.pending_extension))
    else
        destination = M.workspace_path(query)
    end
    M.request_move_operation { kind = kind, source = source, destination = destination }
end

function M.request_path_operation(operation)
    red.state.operation_request = red.workspace.file_operation(
        { kind = operation.kind, path = M.tree_operation_path(operation.path) },
        M.operation_loaded
    )
end

function M.request_move_operation(operation)
    red.state.operation_request = red.workspace.file_operation({
        kind = operation.kind,
        source = M.tree_operation_path(operation.source),
        destination = M.tree_operation_path(operation.destination),
    }, M.operation_loaded)
end

function M.request_paths_operation(operation)
    red.state.operation_request = red.workspace.file_operation(
        { kind = operation.kind, paths = M.tree_operation_paths(operation.paths) },
        M.operation_loaded
    )
end

-- Operation results are discarded once the tree is re-rooted or another
-- operation has started, so a late result cannot reset the wrong tree.
function M.operation_loaded(result, request_id)
    if request_id ~= red.state.operation_request then
        return
    end
    red.state.operation_request = 0
    local kind = util.text(red.state.pending_kind, "operation")
    if not util.boolean(result.ok) then
        red.state.select_created_file = false
        red.ui.message(
            "Neo-tree " .. kind .. " failed: " .. M.optional_text(result.error, "unknown error")
        )
        return
    end
    local created_file = ""
    if util.boolean(red.state.select_created_file) and #result.created > 0 then
        created_file = result.created[1]
        local root = util.text(red.state.document_root)
        if root ~= "" then
            -- The host reports workspace-relative paths; map them into this tree.
            local workspace = util.text(red.state.workspace_root)
            created_file = M.logical_tree_path(paths.file_path(created_file, workspace))
        end
    end
    if kind == "trash" and util.boolean(result.undo_supported) then
        red.state.trash_history =
            util.append(red.state.trash_history, { paths = red.state.pending_paths })
    end
    red.state.selected = red.array()
    red.state.pending_kind = ""
    red.state.select_created_file = false
    red.ui.message("Neo-tree " .. kind .. " complete")
    if created_file ~= "" then
        M.reset_tree_revealing(created_file)
    else
        M.reset_tree()
    end
end

function M.selected_paths(row)
    local paths = red.state.selected
    if #paths == 0 then
        if row.path == "." then
            red.ui.message("The workspace root cannot be modified")
            return red.array()
        end
        return { row.path }
    end
    return paths
end

function M.toggle_selection(path)
    if path == "." then
        return
    end
    local selected = red.state.selected
    if util.contains(selected, path) then
        selected = util.without(selected, path)
    else
        table.insert(selected, path)
    end
    red.state.selected = selected
    M.render()
end

function M.confirm_removal(kind, paths)
    if #paths == 0 then
        return
    end
    red.state.pending_kind = kind
    red.state.pending_paths = paths
    local impact = "Move selected items to the system trash."
    if kind == "delete" then
        impact = "Permanently delete selected items. This cannot be undone."
    end
    red.ui.open_confirm(
        "Confirm " .. kind,
        impact,
        { selected = M.removal_confirmed, cancelled = M.removal_cancelled },
        { destructive = kind == "delete" }
    )
end

function M.removal_cancelled(event)
    red.state.pending_kind = ""
    red.state.pending_paths = red.array()
end

function M.removal_confirmed(item)
    if item.id ~= "accept" then
        red.state.pending_kind = ""
        return
    end
    M.request_paths_operation {
        kind = util.text(red.state.pending_kind),
        paths = red.state.pending_paths,
    }
end

function M.restore_last_trash()
    local history = red.state.trash_history
    if #history == 0 then
        red.ui.message("No trash operation is available to restore")
        return
    end
    local batch = history[#history]
    red.state.pending_kind = "restore"
    red.state.pending_paths = batch.paths
    red.state.operation_request = red.workspace.file_operation(
        { kind = "undo_trash", paths = M.tree_operation_paths(batch.paths) },
        M.restore_loaded
    )
end

function M.restore_loaded(result, request_id)
    if request_id ~= red.state.operation_request then
        return
    end
    red.state.operation_request = 0
    if not util.boolean(result.ok) then
        red.ui.message(
            "Neo-tree restore failed: " .. M.optional_text(result.error, "unknown error")
        )
        return
    end
    local history = red.state.trash_history
    local remaining = red.array()
    local index = 0
    while index < #history - 1 do
        table.insert(remaining, history[index + 1])
        index = index + 1
    end
    red.state.trash_history = remaining
    red.state.pending_kind = ""
    red.ui.message("Neo-tree restore complete")
    M.reset_tree()
end

function M.update_clipboard(action, paths)
    if #paths == 0 then
        return
    end
    local clipboard = red.array()
    for _, entry in ipairs(red.state.clipboard) do
        if not util.contains(paths, entry.path) then
            table.insert(clipboard, entry)
        end
    end
    for _, path in ipairs(paths) do
        table.insert(clipboard, { path = path, action = action })
    end
    red.state.clipboard = clipboard
    red.state.selected = red.array()
    red.ui.message(#paths .. " item(s) marked to " .. action)
    M.render()
end

function M.paste_clipboard(row)
    local clipboard = red.state.clipboard
    if #clipboard == 0 then
        red.ui.message("Neo-tree clipboard is empty")
        return
    end
    local destination = row.path
    if row.kind ~= "directory" then
        destination = M.path_parent(row.path)
    end
    local queue = red.array()
    for _, entry in ipairs(clipboard) do
        table.insert(queue, {
            source = entry.path,
            destination = M.path_join(destination, M.path_name(entry.path)),
            action = entry.action,
        })
    end
    red.state.paste_queue = queue
    red.state.paste_index = 0
    M.run_next_paste()
end

function M.run_next_paste()
    local queue = red.state.paste_queue
    local index = util.integer(red.state.paste_index)
    if index >= #queue then
        red.state.clipboard = red.array()
        red.ui.message("Neo-tree paste complete")
        M.reset_tree()
        return
    end
    local entry = queue[index + 1]
    red.state.operation_request = red.workspace.file_operation({
        kind = entry.action,
        source = M.tree_operation_path(entry.source),
        destination = M.tree_operation_path(entry.destination),
    }, M.paste_loaded)
end

function M.paste_loaded(result, request_id)
    if request_id ~= red.state.operation_request then
        return
    end
    red.state.operation_request = 0
    if not util.boolean(result.ok) then
        red.ui.message("Neo-tree paste stopped: " .. M.optional_text(result.error, "unknown error"))
        M.reset_tree()
        return
    end
    local index = util.integer(red.state.paste_index)
    local entry = red.state.paste_queue[index + 1]
    local clipboard = red.array()
    for _, candidate in ipairs(red.state.clipboard) do
        if candidate.path ~= entry.source then
            table.insert(clipboard, candidate)
        end
    end
    red.state.clipboard = clipboard
    red.state.paste_index = index + 1
    M.run_next_paste()
end

function M.stat_loaded(result)
    if not util.boolean(result.ok) then
        red.ui.message(
            "Neo-tree details failed: " .. M.optional_text(result.error, "unknown error")
        )
        return
    end
    red.ui.message(
        result.path
            .. " · "
            .. result.kind
            .. " · "
            .. util.text(result.size, "0")
            .. " bytes"
            .. " · readonly="
            .. util.text(result.readonly, "false")
    )
end

function M.show_help()
    red.ui.open_picker("Neo-tree keys", {
        {
            id = "search",
            label = "/  find files and folders · D  find folders",
            kind = "Search",
        },
        { id = "jump", label = "Enter  open file or focus folder · Esc  restore tree", kind = "Search" },
        { id = "reveal", label = "Ctrl-Enter  reveal without opening", kind = "Search" },
        { id = "filter", label = "f / Shift-Enter  keep filter · Ctrl-x  clear", kind = "Search" },
        { id = "select", label = "Tab  toggle selection", kind = "Selection" },
        { id = "create", label = "a / A  create file / directory", kind = "Create" },
        { id = "rename", label = "r / b  rename / rename basename", kind = "Rename" },
        {
            id = "clipboard",
            label = "y / x / p / Ctrl-r  copy / cut / paste / clear",
            kind = "Clipboard",
        },
        { id = "direct", label = "c / m  copy / move to path", kind = "Move" },
        { id = "remove", label = "d / T / u / U  delete / trash / restore", kind = "Remove" },
        { id = "details", label = "i / R / ?  details / refresh / help", kind = "Other" },
    }, {}, { selected = M.help_closed })
end

-- The help rows are reference text, but the host requires a picker callback.
function M.help_closed(_) end

function M.reset_tree()
    M.reset_tree_revealing("")
end

function M.reset_tree_revealing(path)
    for _, watch in ipairs(red.state.watches) do
        red.workspace.unwatch(watch.id)
    end
    red.state.watches = red.array()
    red.state.children = red.array()
    red.state.pending_directories = red.array()
    red.state.expanded = { "." }
    M.clear_reveal()
    if path ~= "" then
        M.prepare_reveal(path)
    end
    M.request_directory(".")
    M.request_git_status()
end

return M
