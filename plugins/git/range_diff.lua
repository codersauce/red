-- A range only inspects changes. Git receives revisions before a mandatory
-- separator, and selected filenames are literal even if they contain glob syntax.
local red = require("red")
local patch = require("patch")
local M = {}

-- Red also supplies the raw command tail. Keep quoted paths intact without
-- invoking a shell or expanding metacharacters or backslashes.
function M.parse_command(raw)
    local args = {}
    local pos = raw:find("%S")
    while pos do
        local c = raw:sub(pos, pos)
        local last
        if c == '"' or c == "'" then
            last = raw:find(c, pos + 1, true)
            if not last or (last < #raw and not raw:sub(last + 1, last + 1):match("%s")) then
                return nil, "GitDiff expects a complete quoted argument"
            end
            args[#args + 1] = raw:sub(pos + 1, last - 1)
        else
            last = (raw:find("%s", pos) or (#raw + 1)) - 1
            args[#args + 1] = raw:sub(pos, last)
        end
        pos = raw:find("%S", last + 1)
    end
    return M.parse(args)
end

function M.parse(args)
    local revs, paths = {}, {}
    local separator = false
    for _, arg in ipairs(args) do
        if arg == "" then
            return nil, "GitDiff arguments cannot be empty"
        elseif separator then
            paths[#paths + 1] = arg
        elseif arg == "--" then
            separator = true
        elseif arg:sub(1, 1) == "-" then
            return nil, "GitDiff does not accept Git options"
        else
            revs[#revs + 1] = arg
        end
    end
    if separator and #paths == 0 then
        return nil, "GitDiff requires a path after --"
    elseif #revs == 0 then
        return nil, "GitDiff requires a range"
    elseif #revs > 2 then
        return nil, "GitDiff paths belong after --"
    end
    local first = revs[1]
    if first == "cached" or first == "staged" or first == "working" then
        if #revs ~= 1 then
            return nil, "GitDiff " .. first .. " does not take a second revision"
        end
        local working = first == "working"
        return {
            label = working and "working tree" or "staged",
            revs = {},
            paths = paths,
            cached = not working,
            worktree = working,
        }
    end
    return {
        label = table.concat(revs, " "),
        revs = revs,
        paths = paths,
        worktree = #revs == 1 and not first:find("..", 1, true),
    }
end

function M.args(range, view, entry)
    local args = { "-c", "core.quotePath=false" }
    if entry then
        args[#args + 1] = "--literal-pathspecs"
    end
    local function push(v)
        args[#args + 1] = v
    end
    push("diff")
    push("--no-ext-diff")
    push("--no-textconv")
    push("--color=never")
    push("--find-renames")
    if view == "patch" then
        push("--src-prefix=a/")
        push("--dst-prefix=b/")
        push("--full-index")
    else
        push(view == "stats" and "--numstat" or "--name-status")
        push("-z")
    end
    if range.cached then
        push("--cached")
    end
    for _, rev in ipairs(range.revs) do
        push(rev)
    end
    push("--")
    if entry then
        if red.util.text(entry.original_path) ~= "" then
            push(entry.original_path)
        end
        push(entry.path)
    else
        for _, path in ipairs(range.paths) do
            push(path)
        end
    end
    return args
end

-- The worktree object ID in an index line need not exist in the object
-- database. Replay the displayed patch against its exact old blob instead.
-- Copy unchanged byte ranges directly and verify context and hunk counts.
function M.reconstruct(base, diff)
    local output = {}
    local pos, consumed = 1, 0
    local old, new, side
    for line in diff:gmatch("([^\n]*)\n") do
        if line:sub(1, 3) == "@@ " then
            if old and (old ~= 0 or new ~= 0) then
                return nil
            end
            local ranges = patch.hunk_ranges(line)
            old, new = ranges[1].count, ranges[2].count
            local target = ranges[1].start - (old > 0 and 1 or 0)
            if target < consumed then
                return nil
            end
            local from = pos
            while consumed < target do
                local nl = base:find("\n", pos, true)
                if not nl then
                    return nil
                end
                pos, consumed = nl + 1, consumed + 1
            end
            output[#output + 1] = base:sub(from, pos - 1)
            side = nil
        elseif old then
            local prefix = line:sub(1, 1)
            if prefix == " " or prefix == "-" then
                local finish = base:find("\n", pos, true) or (#base + 1)
                if old == 0 or pos > #base or base:sub(pos, finish - 1) ~= line:sub(2) then
                    return nil
                end
                pos, consumed = finish + 1, consumed + 1
                old = old - 1
            end
            if prefix == " " or prefix == "+" then
                if new == 0 then
                    return nil
                end
                output[#output + 1] = line:sub(2) .. "\n"
                new = new - 1
            elseif prefix == "\\" and side ~= "-" then
                output[#output] = output[#output]:sub(1, -2)
            elseif prefix ~= "-" and prefix ~= "\\" then
                return nil
            end
            side = prefix
        end
    end
    if old ~= 0 or new ~= 0 or diff:sub(-1) ~= "\n" then
        return nil
    end
    output[#output + 1] = base:sub(pos)
    return table.concat(output)
end

-- The returned preview owns an immutable patch. No part of its completion
-- reads the currently selected row, which may change while Git loads a blob.
function M.preview(range, path, diff, event)
    if diff:find("\ndiff --git ", 1, true) then
        return nil, "Select a single file to preview"
    end
    if diff:find("\nBinary files ", 1, true) or diff:find("\nGIT binary patch", 1, true) then
        return nil, "Binary files have no text preview"
    end
    local before, after = diff:match("\nindex (%x+)%.%.(%x+)")
    if not before then
        return nil, "This change has no text patch to preview"
    end
    local row = type(event.detail_line) == "table" and event.detail_line or {}
    local side = event.detail_side
    if event.detail_layout ~= "paired" or (side ~= "after" and side ~= "before") then
        side = row.kind == "removed" and "before" or "after"
    end
    local oid = side == "before" and before or after
    local reconstruct = side == "after" and range.worktree and not after:match("^0+$")
    if reconstruct then
        oid = before
    end
    local line = side == "before" and row.old_line or row.new_line
    return {
        oid = not oid:match("^0+$") and oid or nil,
        patch = reconstruct and diff or nil,
        split = {
            key = "git-range:" .. side .. ":" .. path,
            name = "[Git " .. side .. "] " .. path .. "@" .. range.label,
            line = math.max(0, red.util.integer(line, 1) - 1),
            syntax = path,
            side = side,
        },
    }
end

return M
