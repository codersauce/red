local red = require("red")
local M = {}

function M.initial_state()
    return {
        created = false,
        expanded = { "." },
        children = red.array(),
        watches = red.array(),
        status = { statuses = red.array(), status_index = {} },
        status_entries = red.array(),
        git_request = 0,
        git_timer = "",
        git_refresh_timer = "",
        git_refresh_pending = false,
        git_elapsed = 0,
        git_status_shown = false,
        pending_directories = red.array(),
        cwd_request = 0,
        windows_request = 0,
        cwd = ".",
        -- A non-empty document_root scopes the tree to a directory without
        -- changing the editor cwd; workspace keeps the workspace tree's
        -- view, clipboard and trash history until it is shown again.
        document_root = "",
        workspace_root = "",
        root_request = 0,
        file_workspace = false,
        workspace = nil,
        operation_request = 0,
        current_file = "",
        selected = red.array(),
        clipboard = red.array(),
        trash_history = red.array(),
        pending_kind = "",
        pending_paths = red.array(),
        paste_queue = red.array(),
        paste_index = 0,
        pending_extension = "",
        pending_source = "",
        pending_parent = ".",
        select_created_file = false,
        reveal_target = "",
        reveal_kind = "file",
        reveal_parts = red.array(),
        reveal_index = 0,
        reveal_parent = ".",
        search_query = "",
        search_mode = "",
        search_timer = "",
        search_request = 0,
        search_children = red.array(),
        search_expanded = { "." },
        search_matches = red.array(),
        search_saved_row = "",
        search_saved_expanded = red.array(),
        search_persistent = false,
    }
end

return M
