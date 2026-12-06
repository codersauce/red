local red = require("red")
local M = require("path")

red.test("workspace_tree_paths_pass_through_unchanged", function()
    assert(M.file_path("./src/main.rs", "") == "./src/main.rs")
    assert(M.file_path(".", "") == ".")
    assert(M.operation_path("./src/main.rs", "", "/repo") == "./src/main.rs")
    assert(M.logical_path("./src", "") == "./src")
end)

red.test("translates_logical_rows_to_the_document_directory", function()
    assert(M.file_path(".", "/repo/src") == "/repo/src")
    assert(M.file_path("./sibling.rs", "/repo/src") == "/repo/src/sibling.rs")
    assert(M.file_path("./nested/a.rs", "/repo/src") == "/repo/src/nested/a.rs")
    assert(M.file_path("./etc/hosts", "/") == "/etc/hosts")
    assert(M.file_path("/already/absolute.rs", "/repo/src") == "/already/absolute.rs")
    assert(M.file_path("C:/absolute.rs", "/repo/src") == "C:/absolute.rs")
end)

red.test("maps_operations_to_workspace_relative_paths", function()
    assert(M.operation_path("./sibling.rs", "/repo/src", "/repo") == "./src/sibling.rs")
    assert(M.operation_path(".", "/repo/src", "/repo") == "./src")
    assert(M.operation_path(".", "/repo", "/repo/") == ".")
    assert(M.operation_path("./a.rs", "/repo", "/") == "./repo/a.rs")
    -- Outside the workspace the host rejects the absolute path itself.
    assert(M.operation_path("./a.rs", "/other", "/repo") == "/other/a.rs")
    assert(M.operation_path("./a.rs", "/repository", "/repo") == "/repository/a.rs")
end)

red.test("maps_host_paths_back_to_logical_rows", function()
    assert(M.logical_path("/repo/src", "/repo/src") == ".")
    assert(M.logical_path("/repo/src/", "/repo/src") == ".")
    assert(M.logical_path("/repo/src/nested", "/repo/src") == "./nested")
    assert(M.logical_path("/etc/hosts", "/") == "./etc/hosts")
    -- Created files are reported relative to the workspace.
    local created = M.file_path("./src/new.rs", "/repo")
    assert(created == "/repo/src/new.rs")
    assert(M.logical_path(created, "/repo/src") == "./new.rs")
end)

red.test("roots_the_tree_at_the_active_document_directory", function()
    local root, file = M.document_root("src/main.rs", "/repo/")
    assert(root == "/repo/src" and file == "/repo/src/main.rs")
    root, file = M.document_root("./src/main.rs", "/repo")
    assert(root == "/repo/src" and file == "/repo/src/main.rs")
    root, file = M.document_root("/elsewhere/lib/x.rs", "/repo")
    assert(root == "/elsewhere/lib" and file == "/elsewhere/lib/x.rs")
    root = M.document_root("main.rs", "/")
    assert(root == "/")
    root = M.document_root("/main.rs", "/repo")
    assert(root == "/")
    root = M.document_root("C:/main.rs", "C:/repo")
    assert(root == "C:/")
    root, file = M.document_root("", "/repo/")
    assert(root == "/repo" and file == "")
end)

red.test("document_directory_command_opens_a_panel_rooted_by_the_host", function(t)
    local r = t:run {
        buffers = { { name = "src/main.rs", text = "fn main() {}\n" } },
        command = "NeoTreeDocumentDirectory",
        defer = { "ListDirectory", "GetGitStatus" },
        steps = {
            { reply = "GetGitStatus", value = { statuses = {}, status_index = {}, error = "fixture" } },
        },
    }
    local calls = table.concat(r.calls, ",")
    assert(calls:find("GetWindows", 1, true), calls)
    assert(calls:find("GetConfig", 1, true), calls)
    assert(calls:find("CreatePanel", 1, true), calls)
    assert(calls:find("ListDirectory", 1, true), calls)
    assert(calls:find("GetGitStatus", 1, true), calls)
end)
