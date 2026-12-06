-- Pure, normalized project-path operations shared by Neo-tree actions and rendering.
local red = require("red")
local util = red.util
local M = {}

function M.normalize(value)
    local value = util.replace(value, "\\", "/")
    while util.length(value) > 1 and util.ends_with(value, "/") do
        value = (util.strip_suffix(value, "/") or value)
    end
    return value
end

function M.name(path)
    local path = M.normalize(path)
    local parts = util.rsplit_once(path, "/")
    if util.present(parts) then
        return parts[2]
    end
    return path
end

function M.parent(path)
    local path = M.normalize(path)
    local parts = util.rsplit_once(path, "/")
    if not util.present(parts) then
        return "."
    end
    if (#parts[1] == 0) or parts[1] == "." then
        return "."
    end
    return parts[1]
end

function M.join(parent, child)
    local child = M.normalize(child)
    if util.starts_with(child, "./") or util.starts_with(child, "/") then
        return child
    end
    if parent == "." then
        return "./" .. child
    end
    return M.normalize(parent) .. "/" .. child
end

function M.workspace(path)
    local path = M.normalize(path)
    if util.starts_with(path, "./") or util.starts_with(path, "/") then
        return path
    end
    return "./" .. path
end

function M.extension(name)
    local parts = util.rsplit_once(name, ".")
    if not util.present(parts) then
        return ""
    end
    if #parts[1] == 0 then
        return ""
    end
    return "." .. parts[2]
end

function M.basename(name)
    local suffix = M.extension(name)
    return (util.strip_suffix(name, suffix) or name)
end

function M.tree_path(file, cwd)
    if #file == 0 then
        return ""
    end
    local file = M.normalize(file)
    local cwd = M.normalize(cwd)
    local prefix = cwd .. "/"
    if cwd == "/" then
        prefix = "/"
    end
    local relative = util.strip_prefix(file, prefix)
    if util.present(relative) then
        return "./" .. relative
    end
    if util.starts_with(file, "/") then
        return ""
    end
    if util.starts_with(file, "./") then
        return file
    end
    return "./" .. file
end

function M.is_absolute(path)
    return util.starts_with(path, "/") or string.sub(path, 2, 3) == ":/"
end

-- A directory-scoped tree keeps logical ./ row paths and translates them only
-- at the filesystem boundary. An empty root means the workspace tree.
function M.file_path(path, root)
    if root == "" or path == "" then
        return path
    end
    if path == "." then
        return root
    end
    if M.is_absolute(path) then
        return path
    end
    local relative = (util.strip_prefix(path, "./") or path)
    if root == "/" then
        return "/" .. relative
    end
    return M.join(root, relative)
end

-- Mutations use Red's workspace-confined file operations. Paths outside the
-- workspace stay absolute so the host rejects them with its usual explanation.
function M.operation_path(path, root, workspace)
    if root == "" then
        return path
    end
    local absolute = M.file_path(path, root)
    local workspace = M.normalize(workspace)
    if M.normalize(absolute) == workspace then
        return "."
    end
    local prefix = workspace .. "/"
    if workspace == "/" then
        prefix = "/"
    end
    local relative = util.strip_prefix(absolute, prefix)
    if util.present(relative) then
        return "./" .. relative
    end
    return absolute
end

-- Maps a host (absolute) path back to the logical ./ path of a rooted tree.
function M.logical_path(path, root)
    if root == "" then
        return path
    end
    if M.normalize(path) == M.normalize(root) then
        return "."
    end
    return M.tree_path(path, root)
end

-- The directory of the active document, resolved against the editor cwd.
-- Returns the root and the absolute document path; with no document the
-- tree is rooted at the cwd.
function M.document_root(file, cwd)
    local cwd = M.normalize(cwd)
    local file = M.normalize(file)
    if file == "" then
        return cwd, file
    end
    if not M.is_absolute(file) then
        file = (util.strip_prefix(file, "./") or file)
        if cwd == "/" then
            file = "/" .. file
        else
            file = M.join(cwd, file)
        end
    end
    local root = M.parent(file)
    if root == "." and util.starts_with(file, "/") then
        root = "/"
    end
    if #root == 2 and string.sub(root, 2) == ":" then
        root = root .. "/"
    end
    return root, file
end

function M.reveal_parts(path)
    local path = M.normalize(path)
    local path = (util.strip_prefix(path, "./") or path)
    if (#path == 0) or path == "." then
        return red.array()
    end
    return util.split(path, "/")
end

return M
