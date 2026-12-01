-- Typed porcelain-v2 status parsing. The compatibility view is created only at
-- the Red boundary; all parsing and classification uses the native model.
local red = require("red")
local util = red.util
local M = {}

function M.display_entries(entries)
    local result = red.array()
    for _, entry in ipairs(entries) do
        local parts = (util.rsplit_once(entry.path, "/") or { "", entry.path })
        local label = "~"
        if entry.kind == "untracked" then
            label = "?"
        elseif entry.kind == "conflicted" then
            label = "!"
        elseif entry.x == "R" or entry.y == "R" then
            label = "R"
        elseif entry.x == "A" or entry.y == "A" then
            label = "+"
        elseif entry.x == "D" or entry.y == "D" then
            label = "−"
        end
        table.insert(
            result,
            { entry = entry, filename = parts[2], parent = parts[1], label = label }
        )
    end
    return result
end

function M.parse_status(output)
    return M.status_view(M.parse_porcelain(output, 500))
end

function M.parse_commit_files(output)
    local records = util.split(output, "\x00")
    local entries = red.array()
    local index = 0
    local truncated = false
    while index < util.length(records) do
        local status = records[index + 1]
        if #status == 0 then
            index = index + 1
            goto continue_1
        end
        if util.length(entries) >= 500 then
            truncated = true
            break
        end
        local code = util.char_at(status, 0)
        if index + 1 >= util.length(records) then
            break
        end
        local path = records[index + 2]
        local original_path = nil
        local kind = "changed"
        index = index + 2
        if code == "R" or code == "C" then
            if index >= util.length(records) then
                break
            end
            original_path = path
            path = records[index + 1]
            index = index + 1
            if code == "R" then
                kind = "renamed"
            else
                kind = "copied"
            end
        end
        table.insert(
            entries,
            { path = path, original_path = original_path, x = code, y = ".", kind = kind }
        )
        ::continue_1::
    end
    return { entries = entries, truncated = truncated }
end

function M.parse_porcelain(output, limit)
    local branch = { ahead = 0, behind = 0, stash_count = 0 }
    local changes = red.array()
    local truncated = false
    local records = util.split(output, "\x00")
    local index = 0
    local visible_slots = 0
    while index < util.length(records) do
        local record = records[index + 1]
        local oid = util.strip_prefix(record, "# branch.oid ")
        if util.present(oid) then
            branch.oid = oid
        else
            local head = util.strip_prefix(record, "# branch.head ")
            if util.present(head) then
                branch.head = head
            else
                local upstream = util.strip_prefix(record, "# branch.upstream ")
                if util.present(upstream) then
                    branch.upstream = upstream
                else
                    local counts = util.strip_prefix(record, "# branch.ab ")
                    if util.present(counts) then
                        local fields = util.split_once(counts, " ")
                        if util.present(fields) then
                            branch.ahead = M.parse_count(fields[1])
                            branch.behind = M.parse_count(fields[2])
                        end
                    else
                        local count = util.strip_prefix(record, "# stash ")
                        if util.present(count) then
                            branch.stash_count = M.parse_count(count)
                        else
                            local path = util.strip_prefix(record, "? ")
                            if util.present(path) then
                                if visible_slots >= limit then
                                    truncated = true
                                    break
                                end
                                table.insert(
                                    changes,
                                    { tag = "untracked", path = { value = path } }
                                )
                                visible_slots = visible_slots + 1
                            elseif util.starts_with(record, "u ") then
                                if visible_slots >= limit then
                                    truncated = true
                                    break
                                end
                                local fields = util.split(record, " ")
                                if util.length(fields) >= 11 then
                                    local xy = fields[2]
                                    table.insert(changes, {
                                        tag = "conflicted",
                                        path = { value = M.join_fields(fields, 10) },
                                        index = M.parse_change(util.char_at(xy, 0)),
                                        worktree = M.parse_change(util.char_at(xy, 1)),
                                    })
                                    visible_slots = visible_slots + 1
                                end
                            elseif
                                util.starts_with(record, "1 ") or util.starts_with(record, "2 ")
                            then
                                local fields = util.split(record, " ")
                                local renamed = util.starts_with(record, "2 ")
                                local path_index = 8
                                if renamed then
                                    path_index = 9
                                end
                                if util.length(fields) > path_index then
                                    local xy = fields[2]
                                    local original_path = nil
                                    if renamed and index + 1 < util.length(records) then
                                        original_path = { value = records[index + 2] }
                                        index = index + 1
                                    end
                                    local index_change = M.parse_change(util.char_at(xy, 0))
                                    local worktree_change = M.parse_change(util.char_at(xy, 1))
                                    local slots = 0
                                    if util.present(index_change) then
                                        slots = slots + 1
                                    end
                                    if util.present(worktree_change) then
                                        slots = slots + 1
                                    end
                                    if visible_slots + slots > limit then
                                        truncated = true
                                        if util.present(index_change) then
                                            worktree_change = nil
                                            slots = 1
                                        else
                                            break
                                        end
                                    end
                                    table.insert(changes, {
                                        tag = "tracked",
                                        path = { value = M.join_fields(fields, path_index) },
                                        original_path = original_path,
                                        index = index_change,
                                        worktree = worktree_change,
                                        renamed = renamed,
                                    })
                                    visible_slots = visible_slots + slots
                                    if truncated then
                                        break
                                    end
                                end
                            end
                        end
                    end
                end
            end
        end
        index = index + 1
    end
    return { branch = branch, changes = changes, truncated = truncated }
end

function M.status_view(status)
    local staged = red.array()
    local unstaged = red.array()
    local untracked = red.array()
    local conflicted = red.array()
    for _, change in ipairs(status.changes) do
        if change.tag == "tracked" then
            local path = change.path
            local original_path = change.original_path
            local index = change.index
            local worktree = change.worktree
            local renamed = change.renamed
            local original = nil
            if util.present(original_path) then
                local value = original_path
                original = value.value
            end
            local kind = "changed"
            if renamed then
                kind = "renamed"
            end
            local x = M.change_code(index)
            local y = M.change_code(worktree)
            local entry = { path = path.value, original_path = original, x = x, y = y, kind = kind }
            if x ~= "." then
                table.insert(staged, entry)
            end
            if y ~= "." then
                table.insert(unstaged, entry)
            end
        elseif change.tag == "untracked" then
            local path = change.path
            table.insert(untracked, { path = path.value, x = "?", y = "?", kind = "untracked" })
        elseif change.tag == "conflicted" then
            local path = change.path
            local index = change.index
            local worktree = change.worktree
            table.insert(conflicted, {
                path = path.value,
                x = M.change_code(index),
                y = M.change_code(worktree),
                kind = "conflicted",
            })
        end
    end
    return {
        head = (status.branch.head or ""),
        oid = (status.branch.oid or ""),
        upstream = (status.branch.upstream or ""),
        ahead = status.branch.ahead,
        behind = status.branch.behind,
        stash_count = status.branch.stash_count,
        staged = staged,
        unstaged = unstaged,
        untracked = untracked,
        conflicted = conflicted,
        truncated = status.truncated,
    }
end

function M.parse_change(value)
    if value == "." then
        return nil
    end
    if value == "A" then
        return "added"
    end
    if value == "M" then
        return "modified"
    end
    if value == "D" then
        return "deleted"
    end
    if value == "R" then
        return "renamed"
    end
    if value == "C" then
        return "copied"
    end
    if value == "T" then
        return "type_changed"
    end
    if value == "U" then
        return "updated"
    end
    return "unknown"
end

function M.change_code(value)
    local kind = value
    if not util.present(kind) then
        return "."
    end
    if kind == "added" then
        return "A"
    elseif kind == "modified" then
        return "M"
    elseif kind == "deleted" then
        return "D"
    elseif kind == "renamed" then
        return "R"
    elseif kind == "copied" then
        return "C"
    elseif kind == "type_changed" then
        return "T"
    elseif kind == "updated" then
        return "U"
    elseif kind == "unknown" then
        return "?"
    end
end

function M.parse_count(value)
    local count = 0
    for character in value:gmatch(utf8.charpattern) do
        local digit = tonumber(character, 10)
        if util.present(digit) then
            count = math.max(
                -2147483648,
                math.min(
                    2147483647,
                    math.max(-2147483648, math.min(2147483647, count * 10)) + digit
                )
            )
        end
    end
    return count
end

function M.join_fields(fields, start)
    return table.concat(util.slice(fields, start, util.length(fields)), " ")
end

return M
