-- Git range views share the dashboard and its detail renderer. Each Git
-- completion owns its inputs and is discarded when its view closes.
local red = require("red")
local diff = require("range_diff")
local status = require("status")
local M = require("controller")
local jobs = {}

local function cancel(slot)
    local previous = jobs[slot]
    jobs[slot] = nil
    if previous then
        previous:stop()
    end
end

local function capture(slot, args, done)
    cancel(slot)
    M.record_command(args)
    local chunks, errors = {}, {}
    jobs[slot] = red.process.stream({
        command = M.program,
        args = args,
        cwd = red.util.text(red.state.root, "."),
        raw_output = true,
        env = { LC_ALL = "C", GIT_OPTIONAL_LOCKS = "0", GIT_TERMINAL_PROMPT = "0" },
    }, function(_, event)
        if not jobs[slot] or jobs[slot].id ~= event.process_id then
            return
        end
        local kind = red.util.kind(event)
        if kind == "stdout" then
            chunks[#chunks + 1] = event.line
        elseif kind == "stderr" then
            errors[#errors + 1] = event.line
        elseif kind == "exit" or kind == "error" then
            jobs[slot] = nil
            if kind == "exit" and event.code == 0 then
                done(table.concat(chunks))
            else
                local reason = event.message or red.text.trim(table.concat(errors))
                done(nil, M.bounded_git_error(reason ~= "" and reason or "Git command failed"))
            end
        end
    end)
end

function M.stop_range()
    cancel("verify")
    cancel("list")
    cancel("preview")
    red.state.range = nil
end

function M.close_range()
    M.stop_range()
    M.clear_detail("Select a change to inspect its diff.", true)
    red.state.detail_suppressed = false
    M.refresh_selected_detail(true)
    M.refresh_stats()
    M.force_refresh()
end

function M.open_range(range)
    M.stop_range()
    for _, id in ipairs { red.state.commit_view_process, red.state.stats_process } do
        if id ~= "" then
            red.process.kill(id)
        end
    end
    red.state.commit_view_oid = ""
    red.state.commit_view_process = ""
    red.state.stats_process = ""
    red.state.stats = {}
    red.state.range = range
    range.entries, range.truncated = {}, false
    range.message = "Loading range files…"
    M.clear_detail(range.message, true)
    red.state.detail_suppressed = false
    if not red.state.dashboard_open then
        M.dashboard()
    end
    M.render_dashboard()
    capture("list", diff.args(range, "names"), function(output, err)
        if not output then
            range.message = "Could not load range: " .. err
            M.clear_detail(range.message, true)
            M.render_dashboard()
            return
        end
        local files = status.parse_commit_files(output)
        range.entries, range.truncated = files.entries, files.truncated
        range.message = "This range has no file changes"
        if #range.entries == 0 then
            M.clear_detail(range.message, true)
            M.render_dashboard()
            return
        end
        local entry = range.entries[1]
        M.show_detail({ data = { section = "range", path = entry.path, entry = entry } }, true)
        M.refresh_stats()
    end)
end

function M.preview_range_side(event)
    if red.state.detail_process ~= "" or red.state.detail_timer ~= "" then
        return
    end
    local preview, err = diff.preview(
        red.state.range, red.state.detail_rendered_path, red.state.detail_output, event
    )
    if not preview then
        red.ui.message(err)
        return
    end
    local function opened(base, failure)
        if not base then
            red.ui.warn("Could not preview this side: " .. failure)
            return
        end
        local text = base
        if preview.patch then
            text = diff.reconstruct(base, preview.patch)
        end
        if not text then
            red.ui.warn("The patch does not match its base. Refresh the range and try again.")
            return
        end
        preview.split.text = text
        red.buffers.readonly_split(preview.split, function(reply)
            if red.util.text(reply.error) ~= "" then
                red.ui.warn(reply.error)
            end
        end)
    end
    if preview.oid then
        capture("preview", { "cat-file", "blob", preview.oid }, opened)
    else
        cancel("preview")
        opened("")
    end
end

red.command {
    name = "GitDiff",
    title = "Diff a Git range",
    category = "Git",
    description = "Review revisions, staged changes, or working tree changes. Put paths after --.",
    scope = "global",
    arguments = true,
    run = function(_, invocation)
        local range, err = diff.parse_command(invocation.raw_args)
        if not range then
            red.ui.warn(err)
        elseif #range.revs == 2 then
            capture("verify", { "rev-parse", "--verify", "--quiet", range.revs[2] .. "^{commit}" },
                function(output)
                    if output then
                        M.open_range(range)
                    else
                        red.ui.warn("GitDiff expects two revisions. Put paths after --.")
                    end
                end)
        else
            M.open_range(range)
        end
    end,
}

return M
