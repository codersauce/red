local red = require("red")
local util = red.util
local git_commands = require("commands")
local M = require("controller")

function M.submit_message()
    if util.integer(red.state.commit_buffer, -1) < 0 then
        return
    end
    red.buffers.text(function(event)
        M.with_commit_message(function()
            M.finish_commit_scratch(true, util.text(event.text))
        end)
    end)
end

red.command {
    name = "GitSubmitMessage",
    title = "Submit Git message",
    category = "Git",
    description = "Submit the current Git commit message",
    aliases = { "commit" },
    run = M.submit_message,
}

function M.cancel_message()
    M.with_commit_message(function()
        M.finish_commit_scratch(false, "")
    end)
end

red.command {
    name = "GitCancelMessage",
    title = "Cancel Git message",
    category = "Git",
    description = "Cancel the current Git commit message",
    aliases = { "abort commit" },
    run = M.cancel_message,
}

function M.commit_menu()
    red.ui.open_picker("Commit", {
        { id = "generate", label = "Generate message", kind = "Codex" },
        { id = "create", label = "Write message", kind = "Manual" },
        { id = "amend", label = "Amend commit", kind = "Amend" },
        { id = "no-edit", label = "Amend without editing", kind = "Amend" },
        { id = "cancel", label = "Cancel", kind = "Cancel" },
    }, {}, { selected = M.commit_choice })
end

function M.commit_choice(item)
    if item.id == "cancel" then
        return
    end
    if item.id == "no-edit" then
        red.state.confirm_mode = "commit-no-edit"
        M.open_confirmation("Amend commit", "Rewrite HEAD while keeping its message.")
        return
    end
    local mode = item.id
    local generate = item.id == "generate"
    if generate then
        mode = "create"
    end
    red.state.commit_mode = mode
    red.state.commit_generate_message = generate
    if generate then
        M.begin_git_progress("Preparing commit message context…")
    end
    red.editor.state(M.commit_snapshot_loaded)
end

function M.commit_snapshot_loaded(snapshot)
    -- Editor snapshots are opaque capabilities that are only stored and passed back.
    red.state.commit_snapshot = snapshot
    local text = util.text(red.state.commit_retry_text)
    red.state.commit_retry_text = ""
    red.state.commit_draft_text = text
    if text ~= "" then
        red.state.commit_generate_message = false
    end
    red.state.commit_context_output = ""
    red.state.commit_context_error = ""
    red.state.commit_history_output = ""
    red.state.commit_history_error = ""
    local process_id = red.process.spawn {
        command = M.program,
        args = { "diff", "--cached", "--stat", "--patch", "--no-ext-diff", "--color=never" },
        env = { GIT_PAGER = "cat", LC_ALL = "C" },
        raw_output = true,
        cwd = util.text(red.state.root, "."),
    }
    red.state.commit_context_process = process_id
    red.on("process:" .. process_id, function(_, event)
        M.commit_context_event(event)
    end)
end

function M.commit_context_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_context_process then
            red.state.commit_context_output = red.state.commit_context_output .. line
        end
    elseif util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_context_process then
            red.state.commit_context_error = red.state.commit_context_error .. line
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code == 0 then
            M.finish_commit_context(process_id)
        else
            M.fail_commit_context(process_id, "git diff exited with code " .. exit_code)
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.fail_commit_context(process_id, message)
    end
end

function M.fail_commit_context(process_id, fallback)
    if process_id ~= red.state.commit_context_process then
        return
    end
    red.state.commit_context_process = ""
    local error = red.text.trim(util.text(red.state.commit_context_error))
    if error == "" then
        error = fallback
    end
    if util.boolean(red.state.commit_generate_message) then
        M.complete_git_progress(
            "Commit message preparation failed: " .. M.bounded_git_error(error),
            false
        )
    end
    red.ui.message("Could not read staged changes: " .. error)
    M.open_commit_editor(util.text(red.state.commit_draft_text))
end

function M.finish_commit_context(process_id)
    if process_id ~= red.state.commit_context_process then
        return
    end
    red.state.commit_context_process = ""
    if util.boolean(red.state.commit_generate_message) then
        if red.text.trim(util.text(red.state.commit_context_output)) == "" then
            M.complete_git_progress("No staged changes to describe", false)
            red.ui.message("No staged changes to describe; opening a blank commit message")
            M.open_commit_editor("")
            return
        end
        local count = util.integer(red.state.commit_history_count, 20)
        if count <= 0 then
            M.request_generated_commit_message()
            return
        end
        M.update_git_progress("Generating commit message with Codex…")
        red.ui.message("Generating commit message with Codex…")
        local process_id = red.process.spawn {
            command = M.program,
            args = git_commands.commit_history_args(count),
            env = { GIT_PAGER = "cat", LC_ALL = "C" },
            raw_output = true,
            cwd = util.text(red.state.root, "."),
        }
        red.state.commit_history_process = process_id
        red.on("process:" .. process_id, function(_, event)
            M.commit_history_event(event)
        end)
        return
    end
    M.open_commit_editor(util.text(red.state.commit_draft_text))
end

function M.commit_history_event(event)
    if util.kind(event) == "stdout" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_history_process then
            red.state.commit_history_output = red.state.commit_history_output .. line
        end
    elseif util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_history_process then
            red.state.commit_history_error = red.state.commit_history_error .. line
        end
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code ~= 0 then
            M.warn_commit_history(process_id, "git log exited with code " .. exit_code)
        else
            M.finish_commit_history(process_id)
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.warn_commit_history(process_id, message)
    end
end

function M.warn_commit_history(process_id, fallback)
    if process_id ~= red.state.commit_history_process then
        return
    end
    local error = red.text.trim(util.text(red.state.commit_history_error))
    if error == "" then
        error = fallback
    end
    red.ui.message(
        "Could not read recent commit history; generating from staged changes only: " .. error
    )
    red.state.commit_history_output = ""
    M.finish_commit_history(process_id)
end

function M.finish_commit_history(process_id)
    if process_id ~= red.state.commit_history_process then
        return
    end
    red.state.commit_history_process = ""
    M.request_generated_commit_message()
end

function M.request_generated_commit_message()
    local state = red.state.state
    red.agent.generate_commit_message(util.text(red.state.root, "."), {
        branch = util.text(state.head),
        staged_diff = util.text(red.state.commit_context_output),
        recent_commits = util.text(red.state.commit_history_output),
    }, M.commit_message_generated)
end

function M.commit_message_generated(result)
    local message = red.text.trim(util.text(result.message))
    local error = red.text.trim(util.text(result.error))
    if error ~= "" then
        M.complete_git_progress(
            "Commit message generation failed: " .. M.bounded_git_error(error),
            false
        )
        red.ui.message("Codex could not generate a commit message: " .. error)
    else
        M.complete_git_progress("✓ Commit message generated", true)
    end
    M.open_commit_editor(message)
end

function M.open_commit_editor(message)
    local text = M.commit_editor_text(message, util.text(red.state.commit_context_output))
    red.state.commit_draft_text = ""
    red.state.commit_history_output = ""
    red.state.commit_generate_message = false
    red.buffers.scratch(
        "[Git Commit].gitcommit",
        text,
        { syntax = "gitcommit", submit = "GitSubmitMessage", cancel = "GitCancelMessage" },
        M.commit_scratch_opened
    )
end

function M.commit_scratch_opened(event)
    red.state.commit_buffer = util.integer(event.buffer_index, -1)
    red.editor.info(function(info)
        for _, buffer in ipairs(info.buffers) do
            if buffer.active then
                red.state.commit_buffer_id = buffer.id
            end
        end
    end)
    M.close_dashboard()
end

-- The message can be closed or left without a Git command. Its index can then belong to
-- another buffer, so only the buffer ID tells whether the active buffer is the message.
function M.with_commit_message(action)
    if util.integer(red.state.commit_buffer, -1) < 0 then
        return
    end
    red.editor.info(function(info)
        for _, buffer in ipairs(info.buffers) do
            if buffer.id == red.state.commit_buffer_id then
                if buffer.active then
                    action()
                else
                    red.ui.message("Switch to the Git commit message to submit or cancel it")
                end
                return
            end
        end
        red.state.commit_buffer = -1
        red.ui.message("The Git commit message is no longer open")
    end)
end

function M.restore_finished(result)
    if not util.boolean(result.restored) then
        red.log("Git scratch restore did not restore editor state", result.warnings)
    end
end

function M.finish_commit_scratch(submit, text)
    local index = util.integer(red.state.commit_buffer, -1)
    if index < 0 then
        return
    end
    red.buffers.close_scratch(index)
    local snapshot = red.state.commit_snapshot
    if util.present(snapshot) then
        red.editor.restore(snapshot, M.restore_finished)
    end
    red.state.commit_buffer = -1
    if submit then
        local message = M.commit_message(text)
        if message ~= "" then
            local mode = util.text(red.state.commit_mode)
            if mode == "amend" then
                M.confirm_commit(mode, message)
            else
                M.run_commit(mode, message)
            end
        end
    end
end

function M.commit_context_marker()
    return "# --- Red commit context (not part of the commit message) ---"
end

function M.commit_message(text)
    local message_lines = red.array()
    for _, line in ipairs(util.split(text, "\n")) do
        if line == M.commit_context_marker() then
            break
        end
        table.insert(message_lines, line)
    end
    return red.text.trim(table.concat(message_lines, "\n"))
end

function M.commit_editor_text(message, staged_diff)
    local text = message
    if text == "" then
        text = "\n"
    elseif not util.ends_with(text, "\n") then
        text = text .. "\n"
    end
    text = text .. "\n" .. M.commit_context_marker() .. "\n"
    text = text .. "# Write the commit message above. :w or :wq submits; :q cancels.\n#\n"
    local state = red.state.state
    local branch = util.text(state.head)
    if branch ~= "" then
        text = text .. "# On branch " .. branch .. "\n"
    end
    text = M.append_commit_status(text, "Changes to be committed", state.staged)
    text = M.append_commit_status(text, "Changes not staged for commit", state.unstaged)
    text = M.append_commit_status(text, "Unmerged paths", state.conflicted)
    text = M.append_commit_status(text, "Untracked files", state.untracked)
    if red.text.trim(staged_diff) ~= "" then
        text = text .. "#\n# Staged diff:\n#\n" .. M.commented_diff(staged_diff)
    end
    return text
end

function M.append_commit_status(text, title, entries)
    if #entries == 0 then
        return text
    end
    text = text .. "#\n# " .. title .. ":\n#\n"
    for _, entry in ipairs(entries) do
        local status = util.text(entry.x, "?")
        if status == " " or status == "?" then
            status = util.text(entry.y, "?")
        end
        local path = entry.path
        if util.present(entry.original_path) then
            local original = entry.original_path
            path = original .. " -> " .. path
        end
        text = text .. "#   " .. status .. "  " .. path .. "\n"
    end
    return text
end

function M.commented_diff(diff)
    local commented = red.array()
    local lines = util.split(diff, "\n")
    local index = 0
    while index < #lines and index < 2000 do
        table.insert(commented, "# " .. lines[index + 1])
        index = index + 1
    end
    if index < #lines then
        table.insert(commented, "# … staged diff truncated after 2000 lines")
    end
    return table.concat(commented, "\n") .. "\n"
end

function M.run_commit(mode, message)
    if util.text(red.state.git_task_process) ~= "" or util.text(red.state.commit_process) ~= "" then
        red.ui.message("A Git operation is already in progress")
        return
    end
    red.state.commit_mode = mode
    if mode == "amend" or mode == "--amend" then
        M.begin_git_progress("Amending commit…")
    else
        M.begin_git_progress("Creating commit…")
    end
    local process_id = red.process.spawn {
        command = M.program,
        args = git_commands.commit_args(mode),
        stdin = message .. "\n",
        cwd = util.text(red.state.root, "."),
    }
    red.state.commit_retry_text = message
    red.state.commit_process = process_id
    red.state.commit_error = ""
    red.on("process:" .. process_id, function(_, event)
        M.commit_finished(event)
    end)
end

function M.commit_finished(event)
    if util.kind(event) == "stderr" then
        local process_id = event.process_id
        local line = event.line
        if process_id == red.state.commit_process then
            red.state.commit_error = red.state.commit_error .. line .. "\n"
        end
    elseif util.kind(event) == "error" then
        local process_id = event.process_id
        local message = event.message
        M.fail_commit(process_id, message)
    elseif util.kind(event) == "exit" then
        local process_id = event.process_id
        local code = event.code
        if process_id ~= red.state.commit_process then
            return
        end
        local exit_code = 1
        if util.present(code) then
            local value = code
            exit_code = value
        end
        if exit_code == 0 then
            local mode = util.text(red.state.commit_mode)
            red.state.commit_process = ""
            red.state.commit_error = ""
            red.state.commit_retry_text = ""
            if mode == "amend" or mode == "--amend" then
                M.complete_git_progress("✓ Commit amended successfully", true)
            else
                M.complete_git_progress("✓ Commit created successfully", true)
            end
            M.force_refresh()
        else
            M.fail_commit(process_id, "git commit exited with code " .. exit_code)
        end
    elseif util.kind(event) == "stdout" then
    end
end

function M.fail_commit(process_id, fallback)
    if process_id ~= red.state.commit_process then
        return
    end
    local error = red.text.trim(util.text(red.state.commit_error))
    if error == "" then
        error = fallback
    end
    red.state.commit_process = ""
    red.state.commit_error = ""
    local compact_error = M.bounded_git_error(error)
    M.complete_git_progress("Git commit failed: " .. compact_error, false)
    if compact_error ~= error then
        red.ui.message("Git commit details: " .. error)
    end
    red.editor.state(M.commit_snapshot_loaded)
end

return M
