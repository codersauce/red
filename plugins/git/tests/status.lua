local red = require("red")
local util = red.util
local M = require("status")

red.test("parses_branch_changed_renamed_untracked_and_conflicted_records", function()
    local output =
        "# branch.oid abcdef\x00# branch.head feature/native\x00# branch.upstream origin/main\x00# branch.ab +2 -3\x00# stash 4\x001 M. N... 100644 100644 100644 abc def src/changed file.rs\x002 RM N... 100644 100644 100644 abc def R100 src/new name.rs\x00src/old name.rs\x00? notes/todo.txt\x00u UU N... 100644 100644 100644 100644 abc def ghi src/conflict.rs\x00"
    assert(M.change_code(M.parse_change("M")) == "M", "modified code did not round trip")
    local parsed = M.parse_porcelain(output, 500)
    assert(util.length(parsed.changes) == 4, ("changes=" .. util.length(parsed.changes)))
    local state = M.status_view(parsed)
    assert(state.head == "feature/native")
    assert(state.upstream == "origin/main")
    assert(state.ahead == 2)
    assert(state.behind == 3)
    assert(state.stash_count == 4)
    assert(util.length(state.staged) == 2, ("staged=" .. util.length(state.staged)))
    assert(util.length(state.unstaged) == 1)
    assert(state.staged[2].kind == "renamed")
    assert(state.staged[2].path == "src/new name.rs")
    assert(not util.present(state.staged[1].original_path))
    assert(state.staged[2].original_path == "src/old name.rs")
    assert(state.untracked[1].path == "notes/todo.txt")
    assert(not util.present(state.untracked[1].original_path))
    assert(state.conflicted[1].path == "src/conflict.rs")
end)

red.test("parses_nul_delimited_commit_changes_and_rename_paths", function()
    local files = M.parse_commit_files(
        "M\x00src/changed file.rs\x00A\x00notes/new\tfile.txt\x00R100\x00src/old name.rs\x00src/new name.rs\x00D\x00removed.rs\x00"
    )
    assert(not files.truncated)
    assert(util.length(files.entries) == 4)
    assert(files.entries[1].path == "src/changed file.rs")
    assert(files.entries[1].x == "M")
    assert(files.entries[2].path == "notes/new\tfile.txt")
    assert(files.entries[3].kind == "renamed")
    assert(files.entries[3].original_path == "src/old name.rs")
    assert(files.entries[3].path == "src/new name.rs")
    assert(files.entries[4].x == "D")
end)

red.test("bounds_status_by_visible_slots_not_distinct_paths", function()
    local output =
        "1 MM N... 100644 100644 100644 abc def one.rs\x001 MM N... 100644 100644 100644 abc def two.rs\x00? three.rs\x00"
    local status = M.parse_porcelain(output, 4)
    local view = M.status_view(status)
    assert(view.truncated)
    assert(util.length(view.staged) == 2, ("bounded staged=" .. util.length(view.staged)))
    assert(util.length(view.unstaged) == 2)
    assert((#view.untracked == 0))
end)

red.test("keeps_the_last_available_index_slot_when_a_tracked_path_spans_both_sections", function()
    local output = "? one.rs\x001 MM N... 100644 100644 100644 abc def two.rs\x00"
    local view = M.status_view(M.parse_porcelain(output, 2))
    assert(view.truncated)
    assert(util.length(view.untracked) == 1)
    assert(util.length(view.staged) == 1)
    assert((#view.unstaged == 0))
end)

red.test("saturates_pathological_branch_counts_and_preserves_path_spaces", function()
    local output =
        "# branch.ab +999999999999999999999 -999999999999999999999\x00# stash 999999999999999999999\x00? src/two  spaces.rs\x00"
    local view = M.parse_status(output)
    assert(view.ahead == 2147483647)
    assert(view.behind == 2147483647)
    assert(view.stash_count == 2147483647)
    assert(view.untracked[1].path == "src/two  spaces.rs")
end)
