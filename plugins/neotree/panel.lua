local red = require("red")
local util = red.util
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

function M.show()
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
    red.state.cwd_request = red.config.read("cwd", M.cwd_loaded)
    red.state.windows_request = red.editor.windows(M.windows_loaded)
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
            red.editor.open_location { path = row.path, line = 0, column = 0 }
            M.close()
        end
        return
    end
    if event.action == "Tab" then
        M.toggle_selection(row.path)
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
        red.workspace.file_operation({ kind = "stat", path = row.path }, M.stat_loaded)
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
