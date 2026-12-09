local red = require("red")
local util = red.util
local paths = require("path")
local M = require("controller")

function M.neotree()
    if red.state.created then
        M.close()
        return
    end
    M.show()
end

red.command {
    name = "NeoTree",
    title = "Toggle file tree",
    category = "File",
    description = "Show or hide the workspace file tree",
    aliases = { "explorer", "neotree" },
    scope = "global",
    run = M.neotree,
}

function M.neotree_file_workspace()
    local was_open = red.state.file_workspace
    M.close()
    if was_open then
        return
    end
    red.state.file_workspace = true
    red.state.root_request = red.config.read("file_workspace", M.file_workspace_loaded)
end

red.command {
    name = "NeoTreeFileWorkspace",
    title = "Toggle file workspace tree",
    category = "File",
    description = "Reveal the active file in its workspace or close that tree",
    scope = "global",
    run = M.neotree_file_workspace,
}

function M.file_workspace_loaded(event, request_id)
    if request_id ~= red.state.root_request then
        return
    end
    if util.present(event.value) then
        local context = event.value
        M.show_rooted_tree(
            M.normalize_path(context.root),
            M.normalize_path(context.file),
            M.normalize_path(context.cwd)
        )
    else
        M.show()
    end
    red.state.file_workspace = true
end

function M.neotree_document_directory()
    M.close()
    red.state.root_request = red.editor.windows(M.document_root_windows)
end

red.command {
    name = "NeoTreeDocumentDirectory",
    title = "File tree at current document",
    category = "File",
    description = "Open the file tree rooted in the current document's directory",
    scope = "global",
    run = M.neotree_document_directory,
}

function M.document_root_windows(result, request_id)
    if request_id ~= red.state.root_request then
        return
    end
    local file = ""
    for _, window in ipairs(result.windows) do
        if util.boolean(window.active) then
            file = util.text(window.buffer_path)
        end
    end
    red.state.current_file = file
    red.state.root_request = red.config.read("cwd", M.document_root_cwd)
end

function M.document_root_cwd(event, request_id)
    if request_id ~= red.state.root_request then
        return
    end
    local cwd = M.normalize_path(util.text(event.value, "."))
    local root, file = paths.document_root(util.text(red.state.current_file), cwd)
    M.show_rooted_tree(root, file, cwd)
end

function M.show_rooted_tree(root, file, cwd)
    M.reset_root_state(root)
    red.state.cwd = root
    red.state.workspace_root = cwd
    red.state.current_file = file
    M.prepare_reveal(M.tree_path_for_file(file, root))
    M.show_panel(true)
end

-- Switching between the workspace tree and a directory-scoped tree starts
-- from a fresh state. The workspace tree's view, clipboard and trash history
-- are kept aside while a directory is shown and restored with the workspace.
function M.reset_root_state(root)
    local previous = red.state
    local workspace = previous.workspace
    if util.text(previous.document_root) == "" then
        workspace = {
            view = { expanded = previous.expanded, selected = previous.selected },
            clipboard = previous.clipboard,
            trash_history = previous.trash_history,
        }
    end
    red.state = M.initial_state()
    if root == "" then
        if util.present(workspace) then
            red.state.expanded = workspace.view.expanded
            red.state.selected = workspace.view.selected
            red.state.clipboard = workspace.clipboard
            red.state.trash_history = workspace.trash_history
        end
    else
        red.state.document_root = root
        red.state.workspace = workspace
    end
end

function M.show()
    red.state.file_workspace = false
    if util.text(red.state.document_root) ~= "" then
        M.reset_root_state("")
    end
    red.state.root_request = 0
    M.show_panel(true)
end

function M.show_panel(focus)
    red.state.created = true
    red.ui.create_panel("neotree", {
        side = "left",
        width = 30,
        surface = {
            foreground = { "sideBar.foreground", "editor.foreground" },
            background = { "sideBar.background", "editor.background" },
        },
        border = {
            foreground = { "sideBar.border", "panel.border", "editorLineNumber.foreground" },
            background = { "editor.background" },
        },
    })
    red.ui.update_panel("neotree", M.loading_rows())
    if focus then
        red.ui.focus_panel("neotree")
    end
    if util.text(red.state.document_root) == "" then
        red.state.cwd_request = red.config.read("cwd", M.cwd_loaded)
        red.state.windows_request = red.editor.windows(M.windows_loaded)
    end
    M.request_directory(".")
    M.request_git_status()
end

function M.restore_neotree_pane(_, event)
    for _, pane in ipairs(event.panels) do
        if pane.id == "neotree" and util.boolean(pane.visible) then
            red.storage.read("pane_session", M.neotree_session_loaded)
            return
        end
    end
end

red.on("editor:panes_restore", M.restore_neotree_pane)

function M.neotree_session_loaded(event)
    if util.present(event.value) then
        local saved = event.value
        red.state.expanded = saved.expanded
        red.state.selected = saved.selected
    end
    M.show_panel(false)
end

function M.close()
    red.state.file_workspace = false
    red.state.root_request = 0
    if not red.state.created then
        return
    end
    M.cancel_pending_tree_search()
    for _, watch in ipairs(red.state.watches) do
        red.workspace.unwatch(watch.id)
    end
    red.state.watches = red.array()
    red.state.search_mode = ""
    red.state.search_query = ""
    red.state.search_children = red.array()
    red.state.search_matches = red.array()
    red.ui.close_panel("neotree")
    red.ui.focus_editor()
    red.state.created = false
    M.cancel_git_status()
    red.state.pending_directories = red.array()
end

function M.deactivate()
    M.close()
end

red.lifecycle("deactivate", M.deactivate)

function M.before_exit(_, snapshot)
    -- A directory-scoped tree is transient; persist the workspace tree's view.
    if util.present(red.state.workspace) then
        red.storage.set("pane_session", red.state.workspace.view)
        return
    end
    red.storage.set(
        "pane_session",
        { expanded = red.state.expanded, selected = red.state.selected }
    )
end

red.lifecycle("before_exit", M.before_exit)

function M.panel_event(_, event)
    if event.action == "close" then
        M.close()
        return
    end
    if event.action == "refresh" then
        red.workspace.invalidate_paths(util.text(red.state.cwd, "."))
        M.reload_visible_tree()
        if red.state.search_query ~= "" then
            M.run_tree_search()
        end
        return
    end
    if event.action == "/" or event.action == "D" or event.action == "f" then
        M.begin_tree_search(event.action)
        return
    end
    if event.action == "Ctrl-x" then
        M.clear_tree_search()
        return
    end
    if event.action == "search_query" then
        M.tree_search_query(M.optional_text(event.text, ""))
        return
    end
    if event.action == "search_cancel" then
        M.clear_tree_search()
        return
    end
    if event.action == "search_keep" then
        red.state.search_persistent = true
        red.ui.keep_panel_search("neotree")
        return
    end
    if event.action == "search_submit" or event.action == "search_reveal" then
        if event.action == "search_submit" and red.state.search_persistent then
            red.ui.keep_panel_search("neotree")
            return
        end
        if util.present(event.row) then
            local row = event.row
            M.finish_tree_search(row, event.action == "search_reveal")
        end
        return
    end
    if event.action == "search_move" then
        return
    end
    if event.action == "Ctrl-r" then
        red.state.clipboard = red.array()
        red.ui.message("Neo-tree clipboard cleared")
        M.render()
        return
    end
    if event.action == "u" or event.action == "U" then
        M.restore_last_trash()
        return
    end
    if event.action == "?" then
        M.show_help()
        return
    end
    local row = event.row
    if not util.present(row) then
        return
    end
    local row_id = util.text(row.id)
    if row_id == "loading" or util.starts_with(row_id, "notice:") then
        return
    end
    if event.action == "activate" or event.action == "toggle" then
        if row.kind == "directory" then
            M.toggle_directory(row.path)
        elseif row.kind == "file" then
            red.editor.open_location { path = M.tree_file_path(row.path), line = 0, column = 0 }
            M.close()
        end
        return
    end
    if event.action == "Tab" then
        M.toggle_selection(row.path)
        return
    end
    if
        #event.action == 1
        and string.find("aAdTirbcmyxp", event.action, 1, true)
        and paths.is_absolute(M.tree_operation_path(row.path))
    then
        red.ui.message("Neo-tree file operations are limited to the session workspace")
        return
    end
    if event.action == "a" then
        M.open_create_prompt(row, false)
        return
    end
    if event.action == "A" then
        M.open_create_prompt(row, true)
        return
    end
    if event.action == "d" then
        M.confirm_removal("delete", M.selected_paths(row))
        return
    end
    if event.action == "T" then
        M.confirm_removal("trash", M.selected_paths(row))
        return
    end
    if event.action == "i" then
        red.workspace.file_operation(
            { kind = "stat", path = M.tree_operation_path(row.path) },
            M.stat_loaded
        )
        return
    end
    if event.action == "r" then
        M.open_path_prompt(
            "rename",
            "Rename",
            M.path_name(row.path),
            row.path,
            M.path_parent(row.path)
        )
        return
    end
    if event.action == "b" then
        local name = M.path_name(row.path)
        M.open_path_prompt(
            "basename",
            "Rename basename",
            M.basename(name),
            row.path,
            M.path_parent(row.path)
        )
        red.state.pending_extension = M.name_extension(name)
        return
    end
    if event.action == "c" or event.action == "m" then
        local kind = "copy"
        local title = "Copy to"
        if event.action == "m" then
            kind = "move"
            title = "Move to"
        end
        M.open_path_prompt(kind, title, row.path, row.path, M.path_parent(row.path))
        return
    end
    if event.action == "y" or event.action == "x" then
        local action = "copy"
        if event.action == "x" then
            action = "move"
        end
        M.update_clipboard(action, M.selected_paths(row))
        return
    end
    if event.action == "p" then
        M.paste_clipboard(row)
        return
    end
    if row.kind == "directory" and event.action == "expand" then
        M.expand_directory(row.path)
    end
    if row.kind == "directory" and event.action == "collapse" then
        M.collapse_directory(row.path)
    end
end

red.on("panel:event:neotree", M.panel_event)

return M
