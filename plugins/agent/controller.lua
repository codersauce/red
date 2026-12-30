local red = require("red")
local M = {}

function M.backend_name()
    if red.state.pane.backend == "claude" then
        return "Claude Code"
    end
    if red.state.pane.backend == "omp" then
        return "oh-my-pi"
    end
    return "Codex"
end

function M.initial_state()
    return {
        default_model_info = {},
        default_model_loading = false,
        model_info = {},
        turn_model_info = {},
        accepted_model = {},
        model_catalog = red.array(),
        model_catalog_loaded = false,
        model_catalog_request = -1,
        model_picker_session = "",
        model_picker_loading = false,
        model_selection = {},
        session_browser_open = false,
        session_browser_scope = "red",
        session_browser_query = "",
        session_browser_cwd = "",
        session_browser_request = -1,
        session_browser_searching_contents = false,
        session_browser_reset_selection = false,
        session_browser_debounce = "",
        session_browser_results = red.array(),
        session_browser_results_query = "",
        session_browser_views = {},
        session_browser_selected = "",
        session_browser_selected_index = 0,
        session_browser_preview_open = false,
        session_browser_preview_request = -1,
        session_browser_preview_debounce = "",
        session_browser_preview_cache = {},
        session_switch_target = "",
        model_header_text = "",
        model_header_secondary = "",
        session_id = "",
        pane = M.idle_pane_state(),
        committed_prompt_id = "",
        panel_created = false,
        panel_open = false,
        panel_in_view = true,
        sent_turns = 0,
        focus_panel_on_first_prompt = false,
        permission_request_id = "",
        prompt_history = red.array(),
        transcript = "",
        transcript_blocks = red.array(),
        streaming = false,
        stream_block_id = "",
        block_generation = 0,
        stream_timer = "",
        stream_delta = "",
        stream_trimmed = false,
        history_open = false,
        history_detail = red.array(),
        history_document = red.json.null,
        history_detail_title = "",
        history_selected = "",
        history_agent_only = false,
        ui_phase = "idle",
        ui_label = "",
        activity_rows = red.array(),
        activity_history = red.array(),
        activity_inspector_id = "",
        activity_inspector_detail = red.array(),
        activity_block_id = "",
        thought = "",
        interruption_id = "",
        backend_lost = false,
        interruption_lost_backend = false,
        resume_hint = "",
        resume_age = "",
    }
end

return M
