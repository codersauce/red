local red = require("red")
local util = red.util
local M = require("controller")

function M.begin_tree_search(mode, row)
    if red.state.search_mode == "" then
        M.clear_reveal()
        red.state.search_saved_expanded = red.state.expanded
        if util.present(row) then
            red.state.search_saved_row = util.text(row.id, "")
        end
    end
    red.state.search_mode = mode
    red.state.search_persistent = mode == "f"
    red.ui.open_panel_search("neotree", red.state.search_query, mode)
    if red.state.search_query ~= "" then
        M.run_tree_search()
    elseif mode ~= "f" then
        red.ui.update_panel_search("neotree", "Enter jump · Esc cancel")
    end
end

function M.tree_search_query(query)
    red.state.search_query = query
    M.cancel_pending_tree_search()
    if red.text.trim(query) == "" then
        red.state.search_children = red.array()
        red.state.search_matches = red.array()
        red.ui.update_panel_search("neotree", "")
        M.restore_tree_view(red.state.search_saved_row)
        return
    end
    red.ui.update_panel_search("neotree", "…")
    red.state.search_timer = red.time.set_timeout(60)
end

function M.tree_search_timeout(_, event)
    if event.timer_id ~= red.state.search_timer then
        return
    end
    red.state.search_timer = ""
    M.run_tree_search()
end

red.on("timeout:callback", M.tree_search_timeout)

function M.run_tree_search()
    local query = red.text.trim(red.state.search_query)
    if query == "" then
        return
    end
    red.state.search_request = red.workspace.search_paths(
        util.text(red.state.cwd, "."),
        query,
        red.state.search_mode == "D",
        M.tree_search_loaded
    )
end

function M.tree_search_loaded(result, request_id)
    if
        request_id ~= red.state.search_request
        or red.state.search_mode == ""
        or result.query ~= red.text.trim(red.state.search_query)
        or result.directories_only ~= (red.state.search_mode == "D")
    then
        return
    end
    red.state.search_request = 0
    if util.present(result.error) or #result.matches == 0 then
        local notice = "No matches"
        local status = "0"
        if util.present(result.error) then
            notice = "Search failed"
            status = "error"
            red.ui.message("Neo-tree search failed: " .. result.error)
        end
        red.state.search_children = { { path = ".", entries = red.array(), notice = notice } }
        red.state.search_expanded = { "." }
        red.state.search_matches = red.array()
        red.ui.update_panel_search("neotree", status)
        M.render()
        return
    end
    red.state.search_children = result.children
    red.state.search_expanded = result.expanded
    red.state.search_matches = result.matches
    local count = "" .. result.total
    if result.truncated then
        count = count .. "+"
    end
    red.ui.update_panel_search("neotree", count)
    M.render()
    red.ui.select_panel_row("neotree", result.matches[1].path)
end

function M.finish_tree_search(event)
    if red.text.trim(red.state.search_query) == "" then
        M.clear_tree_search()
        return
    end
    if event.action == "search_keep" or (event.action == "search_submit" and red.state.search_persistent) then
        red.state.search_persistent = true
        red.ui.keep_panel_search("neotree")
        return
    end
    -- The previous results can still be visible during debounce or a pending lookup.
    if red.state.search_timer ~= "" or red.state.search_request ~= 0 or #red.state.search_matches == 0 then
        return
    end
    local row = event.row
    if not util.present(row) or (row.kind ~= "file" and row.kind ~= "directory") then
        return
    end
    if util.starts_with(util.text(row.id, ""), "notice:") then
        return
    end
    if row.kind == "file" and event.action == "search_submit" then
        red.editor.open_location { path = M.tree_file_path(row.path), line = 0, column = 0 }
        M.close()
        return
    end
    -- Search listings contain only matches and their ancestors. Reveal through
    -- the normal directory cache so siblings remain available at every level.
    M.reset_tree_search()
    red.ui.close_panel_search("neotree")
    if row.path == "." then
        M.restore_tree_view(".")
    else
        M.start_reveal(row.path, row.kind)
    end
end

function M.restore_tree_view(saved_row)
    M.render()
    if saved_row ~= "" then
        red.ui.select_panel_row("neotree", saved_row)
    end
end

function M.clear_tree_search()
    local saved_row = red.state.search_saved_row
    M.reset_tree_search()
    red.ui.close_panel_search("neotree")
    M.restore_tree_view(saved_row)
end

function M.reset_tree_search()
    M.cancel_pending_tree_search()
    if red.state.search_mode ~= "" then
        red.state.expanded = red.state.search_saved_expanded
    end
    red.state.search_mode = ""
    red.state.search_query = ""
    red.state.search_children = red.array()
    red.state.search_matches = red.array()
    red.state.search_saved_row = ""
    red.state.search_saved_expanded = red.array()
    red.state.search_expanded = { "." }
    red.state.search_persistent = false
end

function M.cancel_pending_tree_search()
    red.state.search_request = 0
    if red.state.search_timer ~= "" then
        red.time.cancel_timeout(red.state.search_timer)
        red.state.search_timer = ""
    end
end

return M
