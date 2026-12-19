local red = require("red")
local util = red.util
local paths = require("path")
local M = require("controller")

function M.path_name(path)
    return util.text(paths.name(path), "")
end

function M.path_parent(path)
    return util.text(paths.parent(path), ".")
end

function M.path_join(parent, child)
    return util.text(paths.join(parent, child), "")
end

function M.workspace_path(path)
    return util.text(paths.workspace(path), "")
end

function M.name_extension(name)
    return util.text(paths.extension(name), "")
end

function M.basename(name)
    return util.text(paths.basename(name), "")
end

-- All rows use logical ./ paths. A directory-scoped tree translates paths
-- only at the filesystem boundary, so search, navigation and file operations
-- share the same root without changing the editor's working directory.
function M.tree_file_path(path)
    return util.text(paths.file_path(path, util.text(red.state.document_root)), "")
end

function M.tree_operation_path(path)
    return util.text(
        paths.operation_path(
            path,
            util.text(red.state.document_root),
            util.text(red.state.workspace_root)
        ),
        ""
    )
end

function M.tree_operation_paths(list)
    local result = red.array()
    for _, path in ipairs(list) do
        table.insert(result, M.tree_operation_path(path))
    end
    return result
end

function M.logical_tree_path(path)
    return util.text(paths.logical_path(path, util.text(red.state.document_root)), "")
end

function M.reload_visible_tree()
    for _, path in ipairs(red.state.expanded) do
        M.request_directory(path)
    end
    M.request_git_status()
end

function M.request_directory(path)
    local pending = red.array()
    for _, entry in ipairs(red.state.pending_directories) do
        if entry.path ~= path then
            table.insert(pending, entry)
        end
    end
    local request_id = red.workspace.list_directory(M.tree_file_path(path), M.directory_loaded)
    red.state.pending_directories = util.append(pending, { path = path, request_id = request_id })
end

-- Reveal and pane restoration can reach the same directory in either order.
function M.ensure_directory_requested(path)
    for _, entry in ipairs(red.state.pending_directories) do
        if entry.path == path then
            return
        end
    end
    M.request_directory(path)
end

function M.request_git_status()
    if not red.state.created then
        return
    end
    if red.state.git_request ~= 0 then
        red.state.git_refresh_pending = true
        return
    end
    red.time.cancel_timeout(red.state.git_refresh_timer)
    red.state.git_request = red.workspace.git_status(M.tree_file_path("."), M.git_status_loaded)
    red.state.git_timer = red.time.set_timeout(1000)
    red.state.git_refresh_timer = ""
    red.state.git_refresh_pending = false
    red.state.git_elapsed = 0
    if red.state.git_status_shown then
        red.ui.set_panel_status("neotree", "Updating Git status…")
    end
end

function M.directory_loaded(listing, request_id)
    local current = false
    local pending = red.array()
    for _, entry in ipairs(red.state.pending_directories) do
        if entry.request_id == request_id then
            current = true
        else
            table.insert(pending, entry)
        end
    end
    if not red.state.created or not current then
        return
    end
    red.state.pending_directories = pending
    local path = M.logical_tree_path(listing.path)
    if util.present(listing.error) then
        local error = listing.error
        M.set_children_notice(path, M.children_for(path), false, "Cannot read · R retry")
        red.ui.warn("Cannot read " .. listing.path .. ": " .. error)
    else
        local entries = listing.entries
        if util.text(red.state.document_root) ~= "" then
            entries = red.array()
            for _, entry in ipairs(listing.entries) do
                table.insert(
                    entries,
                    { name = entry.name, path = M.path_join(path, entry.name), kind = entry.kind }
                )
            end
        end
        M.set_children(path, entries, util.boolean(listing.truncated))
        if not M.is_watched(path) then
            M.watch_directory(path)
            -- Saved expansions are shared across workspaces. Follow only directories
            -- present in this listing, one level at a time.
            for _, child in ipairs(red.state.expanded) do
                if child ~= "." and M.path_parent(child) == path
                    and M.find_child(entries, M.path_name(child), "directory") then
                    M.ensure_directory_requested(child)
                end
            end
        end
    end
    if util.text(red.state.reveal_target) ~= "" then
        M.continue_reveal()
    else
        M.render()
    end
end

function M.git_status_loaded(result, request_id)
    if not red.state.created or request_id ~= red.state.git_request then
        return
    end
    red.time.cancel_timeout(red.state.git_timer)
    red.state.git_request = 0
    red.state.git_timer = ""
    if util.present(result.error) then
        local error = result.error
        -- Keep the last successful decorations, but never present them as fresh.
        red.state.git_refresh_pending = false
        red.state.git_status_shown = true
        local label = "Git unavailable · R retry"
        if util.present(red.state.status.root) then
            label = "Git stale · R retry"
        end
        red.ui.set_panel_status("neotree", label)
        red.log("Neo-tree Git status: " .. error)
        return
    end
    red.state.status = result
    red.state.status_entries = red.tree.status_entries(result.status_index)
    M.render()
    if red.state.git_status_shown then
        red.ui.set_panel_status("neotree", "")
        red.state.git_status_shown = false
    end
    if red.state.git_refresh_pending then
        M.schedule_git_refresh()
    end
end

function M.schedule_git_refresh()
    if not red.state.created then
        return
    end
    if red.state.git_request ~= 0 then
        red.state.git_refresh_pending = true
        return
    end
    if red.state.git_refresh_timer ~= "" then
        return
    end
    red.state.git_refresh_timer = red.time.set_timeout(250)
end

function M.git_status_timeout(_, event)
    if not red.state.created then
        return
    end
    if event.timer_id == red.state.git_refresh_timer and event.timer_id ~= "" then
        red.state.git_refresh_timer = ""
        M.request_git_status()
    elseif event.timer_id == red.state.git_timer and event.timer_id ~= "" then
        local elapsed = red.state.git_elapsed + 1
        red.state.git_elapsed = elapsed
        red.state.git_status_shown = true
        red.state.git_timer = red.time.set_timeout(1000)
        red.ui.set_panel_status("neotree", "Updating Git status… " .. elapsed .. "s")
    end
end

red.on("timeout:callback", M.git_status_timeout)

function M.cancel_git_status()
    if red.state.git_request ~= 0 then
        red.workspace.cancel_git_status(red.state.git_request)
    end
    red.time.cancel_timeout(red.state.git_timer)
    red.time.cancel_timeout(red.state.git_refresh_timer)
    red.state.git_request = 0
    red.state.git_timer = ""
    red.state.git_refresh_timer = ""
    red.state.git_refresh_pending = false
    red.state.git_status_shown = false
end

function M.directory_changed(event)
    local path = M.logical_tree_path(event.path)
    if not red.state.created or not M.is_watched(path) then
        return
    end
    red.workspace.invalidate_paths(util.text(red.state.cwd, "."))
    M.request_directory(path)
    M.schedule_git_refresh()
    if red.text.trim(red.state.search_query) ~= "" then
        M.run_tree_search()
    end
end

function M.watch_directory(path)
    local watch_id = 700 + #red.state.watches
    local watches = util.append(red.state.watches, { path = path, id = watch_id })
    red.state.watches = watches
    red.on("filesystem:changed:" .. watch_id, function(_, event)
        M.directory_changed(event)
    end)
    red.workspace.watch(M.tree_file_path(path), watch_id, false, 250)
end

function M.is_watched(path)
    for _, watch in ipairs(red.state.watches) do
        if watch.path == path then
            return true
        end
    end
    return false
end

function M.cwd_loaded(event, request_id)
    if not red.state.created or request_id ~= red.state.cwd_request then
        return
    end
    local cwd = util.text(event.value, ".")
    if red.state.cwd ~= "." and red.state.cwd ~= M.normalize_path(cwd) then
        M.cancel_git_status()
        for _, watch in ipairs(red.state.watches) do
            red.workspace.unwatch(watch.id)
        end
        red.state.watches = red.array()
        red.state.children = red.array()
        red.state.expanded = { "." }
        red.state.selected = red.array()
        red.state.pending_directories = red.array()
        red.state.status = M.initial_state().status
        red.state.status_entries = red.array()
        M.clear_reveal()
        M.request_directory(".")
        M.request_git_status()
    end
    red.state.cwd = M.normalize_path(cwd)
    M.try_reveal_current_file()
end

function M.windows_loaded(result, request_id)
    if not red.state.created or request_id ~= red.state.windows_request then
        return
    end
    local path = ""
    for _, window in ipairs(result.windows) do
        if util.boolean(window.active) then
            path = util.text(window.buffer_path)
        end
    end
    red.state.current_file = M.normalize_path(path)
    M.try_reveal_current_file()
end

function M.try_reveal_current_file()
    local file = util.text(red.state.current_file)
    local cwd = util.text(red.state.cwd, ".")
    local tree_path = M.tree_path_for_file(file, cwd)
    if tree_path == "" then
        M.render()
        return
    end
    if tree_path == util.text(red.state.reveal_target) then
        return
    end
    M.start_reveal(tree_path)
end

function M.tree_path_for_file(file, cwd)
    return util.text(paths.tree_path(file, cwd), "")
end

function M.start_reveal(tree_path, target_kind)
    if not M.prepare_reveal(tree_path, target_kind) then
        return
    end
    M.add_expanded(".")
    M.continue_reveal()
end

function M.prepare_reveal(tree_path, target_kind)
    local parts = paths.reveal_parts(tree_path)
    if util.length(parts) == 0 then
        return false
    end
    red.state.reveal_kind = target_kind or "file"
    red.state.reveal_target = tree_path
    red.state.reveal_parts = parts
    red.state.reveal_index = 0
    red.state.reveal_parent = "."
    return true
end

function M.continue_reveal()
    local parts = red.state.reveal_parts
    local index = util.integer(red.state.reveal_index)
    local parent = util.text(red.state.reveal_parent, ".")
    if not M.has_children(parent) then
        M.ensure_directory_requested(parent)
        return
    end
    local kind = "directory"
    local final = index == #parts - 1
    if final then
        kind = red.state.reveal_kind
    end
    local child = M.find_child(M.children_for(parent), parts[index + 1], kind)
    if not util.present(child) then
        red.ui.warn("Neo-tree could not reveal " .. red.state.reveal_target)
        M.clear_reveal()
        M.render()
        return
    end
    if final then
        local row_id = child.path
        M.clear_reveal()
        M.render()
        red.ui.select_panel_row("neotree", row_id)
        return
    end
    M.add_expanded(child.path)
    red.state.reveal_parent = child.path
    red.state.reveal_index = index + 1
    if M.has_children(child.path) then
        M.continue_reveal()
    else
        M.ensure_directory_requested(child.path)
        M.render()
    end
end

function M.clear_reveal()
    red.state.reveal_target = ""
    red.state.reveal_parts = red.array()
    red.state.reveal_index = 0
    red.state.reveal_parent = "."
end

function M.find_child(entries, name, kind)
    for _, entry in ipairs(entries) do
        if entry.kind == kind and entry.name == name then
            return entry
        end
    end
    return nil
end

function M.set_children(path, entries, truncated)
    M.set_children_notice(path, entries, truncated, "")
end

function M.set_children_notice(path, entries, truncated, notice)
    local children = red.array()
    for _, child in ipairs(red.state.children) do
        if child.path ~= path then
            table.insert(children, child)
        end
    end
    table.insert(
        children,
        { path = path, entries = entries, truncated = truncated, notice = notice }
    )
    red.state.children = children
end

function M.has_children(path)
    for _, child in ipairs(red.state.children) do
        if child.path == path then
            return true
        end
    end
    return false
end

function M.children_for(path)
    for _, child in ipairs(red.state.children) do
        if child.path == path then
            return child.entries
        end
    end
    return red.array()
end

function M.toggle_directory(path)
    if M.is_expanded(path) then
        M.collapse_directory(path)
    else
        M.expand_directory(path)
    end
end

function M.expand_directory(path)
    M.add_expanded(path)
    if M.has_children(path) then
        M.render()
    else
        M.request_directory(path)
        M.render()
    end
end

function M.collapse_directory(path)
    red.state.expanded = util.without(red.state.expanded, path)
    M.render()
end

function M.add_expanded(path)
    if not M.is_expanded(path) then
        red.state.expanded = util.append(red.state.expanded, path)
    end
end

function M.is_expanded(path)
    return util.contains(red.state.expanded, path)
end

function M.render()
    if not red.state.created then
        return
    end
    if red.text.trim(red.state.search_query) ~= "" then
        red.tree.update_directory(
            "neotree",
            util.text(red.state.cwd, "."),
            red.state.search_children,
            red.state.search_expanded,
            red.state.selected,
            red.state.clipboard,
            M.optional_text(red.state.status.root, ""),
            red.state.status_entries,
            red.state.search_matches
        )
        return
    end
    red.tree.update_directory(
        "neotree",
        util.text(red.state.cwd, "."),
        red.state.children,
        red.state.expanded,
        red.state.selected,
        red.state.clipboard,
        M.optional_text(red.state.status.root, ""),
        red.state.status_entries
    )
end

function M.loading_rows()
    return {
        {
            id = "loading",
            path = ".",
            expanded = false,
            kind = "directory",
            segments = {
                M.segment(" ", red.array(), false),
                M.segment("Loading...", { "gitDecoration.ignoredResourceForeground" }, false),
            },
            right_segments = red.array(),
        },
    }
end

function M.segment(text, foreground, bold)
    return { text = text, semantic = { foreground = foreground, bold = bold } }
end

function M.optional_text(value, fallback)
    if util.present(value) then
        local text = value
        return text
    end
    return fallback
end

function M.normalize_path(path)
    return util.text(paths.normalize(path), "")
end

return M
