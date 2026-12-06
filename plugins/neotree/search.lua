local red = require("red")
local util = red.util
local M = require("controller")

function M.begin_tree_search(mode)
    if red.state.search_mode == "" then
        red.state.search_saved_expanded = red.state.expanded
    end
    red.state.search_mode = mode
    red.state.search_persistent = mode == "f"
    local prefix = "/"
    if mode == "D" then
        prefix = "D"
    end
    if mode == "f" then
        prefix = "f"
    end
    red.ui.open_panel_search("neotree", red.state.search_query, prefix)
    if red.state.search_query ~= "" then
        M.run_tree_search()
    end
end

function M.tree_search_query(query)
    red.state.search_query = query
    M.cancel_pending_tree_search()
    if red.text.trim(query) == "" then
        red.state.search_children = red.array()
        red.state.search_matches = red.array()
        red.ui.update_panel_search("neotree", "")
        M.render()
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
    if util.present(result.error) then
        local error = result.error
        red.ui.update_panel_search("neotree", "error")
        red.ui.message("Neo-tree search failed: " .. error)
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
    if #result.matches > 0 then
        red.ui.select_panel_row("neotree", result.matches[1].path)
    end
end

function M.finish_tree_search(row, reveal_only)
    if red.state.search_persistent and not reveal_only then
        red.ui.keep_panel_search("neotree")
        if row.kind == "directory" then
            return
        end
    end
    if row.kind == "file" and not reveal_only then
        red.editor.open_location { path = M.tree_file_path(row.path), line = 0, column = 0 }
        M.close()
        return
    end
    -- Keep the synthetic ancestry available while leaving the bounded search
    -- projection, even when its parents were not expanded before searching.
    for _, listing in ipairs(red.state.search_children) do
        M.set_children(listing.path, listing.entries, false)
    end
    red.state.expanded = red.state.search_expanded
    M.cancel_pending_tree_search()
    red.state.search_mode = ""
    red.state.search_query = ""
    red.state.search_children = red.array()
    red.state.search_matches = red.array()
    red.ui.close_panel_search("neotree")
    M.render()
    red.ui.select_panel_row("neotree", row.path)
end

function M.clear_tree_search()
    M.cancel_pending_tree_search()
    if red.state.search_mode ~= "" then
        red.state.expanded = red.state.search_saved_expanded
    end
    red.state.search_mode = ""
    red.state.search_query = ""
    red.state.search_children = red.array()
    red.state.search_matches = red.array()
    red.state.search_saved_expanded = red.array()
    red.state.search_persistent = false
    red.ui.close_panel_search("neotree")
    M.render()
end

function M.cancel_pending_tree_search()
    red.state.search_request = 0
    if red.state.search_timer ~= "" then
        red.time.cancel_timeout(red.state.search_timer)
        red.state.search_timer = ""
    end
end

return M
